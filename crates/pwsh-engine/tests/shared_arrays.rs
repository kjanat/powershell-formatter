use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::invoke_bound;
use pwsh_engine::run;
use pwsh_engine::run_with_streams;
use pwsh_runtime::Array;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

const SETUP: &str = r#"
    $t=[Collections.Generic.IAlternateEqualityComparer[string,string]]
    $l=([ordered]@{}).Keys.SyncRoot
"#;

fn records(body: &str) -> Vec<Result<Value, &'static str>> {
    let mut session = Session::default();
    session.set_execution_limits(ExecutionLimits {
        heap_bytes: Some(32768),
        string_units: Some(1024),
        ..Default::default()
    });
    let mut out = Vec::new();
    let result = run_with_streams(&mut session, &format!("{SETUP}{body}"), |record| {
        out.push(
            record
                .map(|r| r.value().clone())
                .map_err(|e| e.stream_record().unwrap().0),
        );
        Continue(())
    })
    .unwrap();
    assert_eq!(result, Continue(()));
    assert_eq!(session.live_objects(), 0);
    out
}

#[test]
fn array_list_preserves_shared_element_identity_without_expanding_names() {
    let source = format!(
        r#"
        $d=$t.GetGenericTypeDefinition()
        {}
        $a=$l.ToArray($t)
        $a.GetType().GetElementType().Equals($t)
        $a.Clone().GetType().GetElementType().Equals($t)
        $a.GetType().Equals($t.MakeArrayType())
        ($a * 2).GetType().GetElementType().Equals($t)
        "#,
        "$t=$d.MakeGenericType($t,$t);".repeat(32)
    );
    assert_eq!(records(&source), vec![Ok(Value::Boolean(true)); 4]);
}

#[test]
fn shared_jagged_arrays_accept_matching_vectors_and_preserve_aliases() {
    assert_eq!(
        records(
            r#"
            $a=$l.ToArray($t)
            $null=$l.Add($a)
            $b=$l.ToArray($t.MakeArrayType())
            $b[0].Equals($a)
            $c=$b * 2
            $c[1].Equals($a)
            $c.GetType().GetElementType().Equals($a.GetType())
            $b[0]=$null
            $null -eq $b[0]
            $c[0].Equals($a)
            "#
        ),
        vec![Ok(Value::Boolean(true)); 5]
    );
}

#[test]
fn shared_vector_interface_constraints_apply_to_conversion_and_mutation() {
    assert_eq!(
        records(
            r#"
            $a=$l.ToArray('Collections.Generic.IAlternateEqualityComparer[string,string]')
            $a.GetType().GetElementType().Equals($t)
            $wrong=$l.ToArray([Collections.Generic.IAlternateEqualityComparer[int,int]])
            $i=[Collections.Generic.IEnumerable[int]].GetGenericTypeDefinition().MakeGenericType($t)
            $null=$l.Add($a)
            $b=$l.ToArray($i).Clone()
            $b.GetType().GetElementType().Equals($i)
            $b.SetValue($wrong,0)
            $b[0].Equals($a)
            $b.SetValue($null,0)
            $b.SetValue($a,0)
            $b[0].Equals($a)
            "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Err("InvalidCastException"),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
        ]
    );
}

#[test]
fn null_elements_require_a_reference_or_nullable_type() {
    assert_eq!(
        records(
            r#"
            $list=[Collections.Generic.List[int]].GetGenericTypeDefinition().MakeGenericType($t)
            $e=$list.GetMethod('GetEnumerator').ReturnType
            $nullable=[Nullable[int]].GetGenericTypeDefinition().MakeGenericType($e)
            $null=$l.Add($null)
            $l.ToArray($e)
            $l.ToArray($nullable).GetType().GetElementType().Equals($nullable)
            "#
        ),
        [Err("InvalidCastException"), Ok(Value::Boolean(true))]
    );
}

#[test]
fn array_list_retains_nested_function_pointer_calling_conventions() {
    assert_eq!(
        records(
            r#"
        $p=[int].MakeFunctionPointerType(@(), $true)
        $t=[Collections.Generic.List[int]].GetGenericTypeDefinition().MakeGenericType($p.MakeArrayType())
        $a=$l.ToArray($t)
        $a.GetType().GetElementType().Equals($t)
        $a.Clone().GetType().GetElementType().GetGenericArguments()[0].GetElementType().IsUnmanagedFunctionPointer
        $l.ToArray($p)
    "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Err("ArrayTypeMismatchException")
        ]
    );
}

#[test]
fn shared_arrays_enforce_the_element_constraint_after_cloning() {
    assert_eq!(
        records(
            r#"
        $null=$l.Add($null)
        $a=$l.ToArray($t)
        $a.GetType().GetElementType().Equals($t)
        $b=$a.Clone()
        $b.SetValue('bad',0)
        $null -eq $b[0]
        $null=$l.Add(1)
        $l.ToArray($t)
    "#
        ),
        [
            Ok(Value::Boolean(true)),
            Err("InvalidCastException"),
            Ok(Value::Boolean(true)),
            Err("InvalidCastException")
        ]
    );
}

#[test]
fn vector_and_clone_charge_storage_once_per_array_and_share_the_signature() {
    for (body, argument) in [("$l.ToArray; $t", true), ("$l.ToArray($t).Clone", false)] {
        let mut session = Session::default();
        let mut roots = Vec::new();
        let result = run(&mut session, &format!("{SETUP}{body}"), |record| {
            roots.push(record);
            Continue(())
        })
        .unwrap();
        assert_eq!(result, Continue(()));
        let args = if argument {
            vec![roots[1].value().clone()]
        } else {
            vec![]
        };
        let before = session.heap_bytes();
        let exact = before + Array::signature_allocation_bytes(0);
        session.set_execution_limits(ExecutionLimits {
            heap_bytes: Some(exact - 1),
            ..Default::default()
        });
        assert!(matches!(
            invoke_bound(&mut session, &roots[0], &args),
            Err(Error::ResourceLimit {
                resource: Resource::HeapBytes,
                ..
            })
        ));
        assert_eq!(session.heap_bytes(), before);
        session.set_execution_limits(ExecutionLimits {
            heap_bytes: Some(exact),
            ..Default::default()
        });
        let array = invoke_bound(&mut session, &roots[0], &args)
            .unwrap()
            .unwrap();
        assert_eq!(session.heap_bytes(), exact);
        drop(array);
        session.collect();
        assert_eq!(session.heap_bytes(), before);
    }
}

#[test]
fn interned_closed_vectors_use_the_same_array_store_checks() {
    for element in ["[int[]](1,2)", "[string[]]('x','y')"] {
        let scalar = if element.starts_with("[int") {
            "int"
        } else {
            "string"
        };
        for family in ["IEnumerable", "IList", "IReadOnlyList"] {
            let name = format!("Collections.Generic.{family}[{scalar}]");
            assert_eq!(
                records(&format!(
                    r#"
                $null=$l.Add({element})
                $a=$l.ToArray([{name}])
                $b=$l.ToArray('{name}')
                $a[0].Length
                $b[0].Length
                $a.GetType().GetElementType().Equals([{name}])
                $b.GetType().Equals($a.GetType())
            "#
                )),
                [
                    Ok(Value::Int32(2)),
                    Ok(Value::Int32(2)),
                    Ok(Value::Boolean(true)),
                    Ok(Value::Boolean(true))
                ]
            );
        }
    }
}

#[test]
fn named_reference_arrays_keep_null_defaults_and_check_stores() {
    assert_eq!(
        records(
            r#"
        $null=$l.Add($null)
        $a=$l.ToArray([uri])
        $a.GetType().GetElementType().Equals([uri])
        $a.Clear()
        $a[0] -eq $null
        $null=$l.Add('not a Uri object')
        $l.ToArray([uri])
    "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Err("InvalidCastException")
        ]
    );
}

#[test]
fn boxed_scalar_stores_check_the_closed_interface_or_nullable_type() {
    for element in ["Nullable", "IComparable"] {
        assert_eq!(
            records(&format!(
                r#"
            $null=$l.Add(1)
            $a=$l.ToArray([{element}[int]])
            $a[0]
            $a.SetValue(2,0)
            $a[0]
            $a.SetValue('wrong',0)
            $a[0]
            $a.Clear()
            $a[0] -eq $null
            $l.ToArray([{element}[long]])
        "#
            )),
            [
                Ok(Value::Int32(1)),
                Ok(Value::Int32(2)),
                Err("InvalidCastException"),
                Ok(Value::Int32(2)),
                Ok(Value::Boolean(true)),
                Err("InvalidCastException"),
            ]
        );
    }
}

#[test]
fn copy_to_checks_closed_array_elements_even_for_empty_arrays() {
    assert_eq!(
        records(
            r#"
        $list=[Collections.Generic.List[int]].GetGenericTypeDefinition().MakeGenericType($t)
        $iface=[Collections.Generic.IEnumerable[int]].GetGenericTypeDefinition().MakeGenericType($t)
        $a=$l.ToArray($list)
        $b=$l.ToArray($iface)
        $a.CopyTo($b,0)
        $b.CopyTo($a,0)
        $a.Length
        $a.CopyTo($l.ToArray([Collections.Generic.List[string]]),0)
        $a.CopyTo($l.ToArray($list.MakeArrayType()),0)
        $a.CopyTo($l.ToArray([Collections.Generic.IEnumerable[string]]),0)
        $b.Length
        $b.CopyTo($l.ToArray([int]),0)
        $b.Length
        "#
        ),
        [
            Ok(Value::Int32(0)),
            Err("ArrayTypeMismatchException"),
            Err("ArrayTypeMismatchException"),
            Ok(Value::Int32(0)),
            Err("ArrayTypeMismatchException"),
            Ok(Value::Int32(0)),
        ]
    );
}

#[test]
fn copy_to_supports_vector_interfaces_and_checks_each_downcast() {
    assert_eq!(
        records(
            r#"
        $iface=[Collections.Generic.IEnumerable[int]].GetGenericTypeDefinition().MakeGenericType($t)
        $vector=$t.MakeArrayType()
        $a=$l.ToArray($t)
        $null=$l.Add($a)
        $null=$l.Add($a)
        $src=$l.ToArray($vector)
        $dst=$l.ToArray($iface)
        $dst[0]=$null
        $src.CopyTo($dst,0)
        $dst[0].Equals($a)
        $dst[0]=$null
        $dst.CopyTo($src,0)
        $null -eq $src[0]
        $list=[Collections.Generic.List[int]].GetGenericTypeDefinition().MakeGenericType($t)
        $l.Clear()
        $null=$l.Add($null)
        $null=$l.Add($null)
        $other=$l.ToArray($list)
        $dst[1]=$a
        $dst.CopyTo($other,0)
        "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Err("InvalidCastException")
        ]
    );
}

#[test]
fn failed_copy_to_keeps_the_successful_prefix_and_the_unwritten_tail() {
    assert_eq!(
        records(
            r#"
        $null=$l.Add(1)
        $null=$l.Add(2)
        $dst=$l.ToArray([IComparable[int]])
        $src=[object[]](42,'bad')
        $src.CopyTo($dst,0)
        $dst[0]
        $dst[1]
        $ints=[int[]](0,0)
        $dst.CopyTo($ints,0)
        $ints[0]
        $ints[1]
        $ints.CopyTo($dst,0)
        $dst[0]
        "#
        ),
        [
            Err("InvalidCastException"),
            Ok(Value::Int32(42)),
            Ok(Value::Int32(2)),
            Ok(Value::Int32(42)),
            Ok(Value::Int32(2)),
            Ok(Value::Int32(42))
        ]
    );
}

#[test]
fn nullable_element_storage_is_distinct_from_its_value_type() {
    assert_eq!(
        records(
            r#"
        $a=$l.ToArray([Nullable[int]])
        $b=$l.ToArray([int])
        $a.CopyTo($b,0)
        $b.CopyTo($a,0)
        $a.CopyTo($a,0)
        $a.Length
        "#
        ),
        [
            Err("ArrayTypeMismatchException"),
            Err("ArrayTypeMismatchException"),
            Ok(Value::Int32(0))
        ]
    );
}

#[test]
fn copy_to_does_not_render_shared_parameter_trees() {
    let source = format!(
        r#"
        $d=$t.GetGenericTypeDefinition()
        {}
        $list=[Collections.Generic.List[int]].GetGenericTypeDefinition().MakeGenericType($t)
        $iface=[Collections.Generic.IEnumerable[int]].GetGenericTypeDefinition().MakeGenericType($t)
        $null=$l.Add($null)
        $a=$l.ToArray($list)
        $b=$l.ToArray($iface)
        $a.CopyTo($b,0)
        $b.CopyTo($a,0)
        $null -eq $a[0]
    "#,
        "$t=$d.MakeGenericType($t,$t);".repeat(32)
    );
    assert_eq!(records(&source), [Ok(Value::Boolean(true))]);
}

#[test]
fn copy_to_named_interfaces_checks_boxed_values_and_array_references() {
    assert_eq!(
        records(
            r#"
        $null=$l.Add(1)
        $s=$l.ToArray([IComparable[int]])
        $d=$l.ToArray([IComparable])
        $d[0]=$null
        $s.CopyTo($d,0)
        $d[0]
        $v=$l.ToArray([ValueType])
        $v[0]=$null
        $s.CopyTo($v,0)
        $v[0]
        $l.Clear()
        $a=$l.ToArray([Collections.Generic.List[int]])
        $null=$l.Add($a)
        $s=$l.ToArray([Collections.Generic.List[int][]])
        $d=$l.ToArray([Collections.IEnumerable])
        $d[0]=$null
        $s.CopyTo($d,0)
        $d[0].Equals($a)
        $v=$l.ToArray([Array])
        $v[0]=$null
        $s.CopyTo($v,0)
        $v[0].Equals($a)
    "#
        ),
        [
            Ok(Value::Int32(1)),
            Ok(Value::Int32(1)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true))
        ]
    );
}

#[test]
fn copy_to_enum_storage_preserves_unnamed_values_and_widens() {
    assert_eq!(
        records(
            r#"
        $src=[int[]](2,9,-1)
        $null=$l.Add([DayOfWeek]::Sunday)
        $dst=$l.ToArray([DayOfWeek]) * 3
        $src.CopyTo($dst,0)
        $dst[0]
        $dst[1]
        $wide=[long[]](0,0,0)
        $dst.CopyTo($wide,0)
        $wide[1]
        $wide[2]
        $bits=[uint[]](0,0,0)
        $dst.CopyTo($bits,0)
        $bits[2]
        $bits.CopyTo($dst,0)
        $dst.CopyTo($src,0)
        $src[2]
        $b=[byte[]](3,2,1)
        $b.CopyTo($dst,0)
        $dst[0]
        $wide.CopyTo($dst,0)
    "#
        ),
        [
            Ok(pwsh_runtime::enums::DayOfWeek::Tuesday.into()),
            Ok(Value::Enum(
                pwsh_runtime::enums::EnumKind::DayOfWeek.from_storage(9)
            )),
            Ok(Value::Int64(9)),
            Ok(Value::Int64(-1)),
            Ok(Value::UInt32(u32::MAX)),
            Ok(Value::Int32(-1)),
            Ok(pwsh_runtime::enums::DayOfWeek::Wednesday.into()),
            Err("ArrayTypeMismatchException")
        ]
    );
}

#[test]
fn nested_array_copy_distinguishes_vectors_pointers_and_boxing() {
    for (element, target) in [
        (
            "[Collections.Generic.List[int]].MakeArrayType(1)",
            "object[][]",
        ),
        (
            "[Collections.Generic.List[int]].MakePointerType().MakeArrayType()",
            "object[][]",
        ),
        ("[int]", "IComparable[]"),
        ("[int]", "ValueType[]"),
    ] {
        let source = format!(
            r#"
            $a=$l.ToArray({element})
            $null=$l.Add($a)
            $s=$l.ToArray([object])
            $l.Clear()
            $null=$l.Add($null)
            $d=$l.ToArray([{target}])
            $s.CopyTo($d,0)
            $null -eq $d[0]
        "#
        );
        assert_eq!(
            records(&source),
            [Err("InvalidCastException"), Ok(Value::Boolean(true))],
            "{element} to {target}"
        );
    }
    assert_eq!(
        records(
            r#"
        $a=$l.ToArray([int[]])
        $null=$l.Add($a)
        $s=$l.ToArray([object])
        $l.Clear()
        $null=$l.Add($null)
        $d=$l.ToArray([array[]])
        $s.CopyTo($d,0)
        $d[0].Equals($a)
    "#
        ),
        [Ok(Value::Boolean(true))]
    );
}

#[test]
fn string_index_assignment_converts_null_but_array_copy_preserves_it() {
    assert_eq!(
        records(
            r#"
        $a=[string[]]('a','b')
        $a[0]=$null
        $null -eq $a[0]
        $a[0].Length
        $b=[object[]]($null,$null)
        $b.CopyTo($a,0)
        $null -eq $a[0]
    "#
        ),
        [
            Ok(Value::Boolean(false)),
            Ok(Value::Int32(0)),
            Ok(Value::Boolean(true))
        ]
    );
}

#[test]
fn copy_errors_show_closed_types_without_assembly_qualifiers() {
    let source = format!(
        r#"{SETUP}
        $a=$l.ToArray([Collections.Generic.List[int]].MakeArrayType(1))
        $null=$l.Add($a)
        $s=$l.ToArray([object])
        $l.Clear()
        $null=$l.Add($null)
        $d=$l.ToArray([object[][]])
        $s.CopyTo($d,0)
        $s.CopyTo($l.ToArray([IComparable[int]]),0)
    "#
    );
    let mut errors = Vec::new();
    let result = run_with_streams(&mut Session::default(), &source, |record| {
        if let Err(e) = record {
            errors.push(e.stream_record().unwrap().1);
        }
        Continue(())
    })
    .unwrap();
    assert_eq!(result, Continue(()));
    assert_eq!(errors,["System.Object[][]","System.IComparable`1[System.Int32]"].map(|target|
        format!(r#"Exception calling "CopyTo" with "2" argument(s): "Unable to cast object of type 'System.Collections.Generic.List`1[System.Int32][*][]' to type '{target}'.""#)));
}
