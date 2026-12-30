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
