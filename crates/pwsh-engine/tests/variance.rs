//! Differential probes for nested CLR interfaces and array conversions.
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn check(script: &str, expected: &[bool]) {
    let mut session = Session::default();
    let mut values = Vec::new();
    let state = run_with_streams(&mut session, script, |event| {
        values.push(event.unwrap().value().clone());
        Continue(())
    })
    .unwrap();
    assert_eq!(state, Continue(()));
    assert_eq!(session.live_objects(), 0);
    assert_eq!(
        values,
        expected
            .iter()
            .copied()
            .map(Value::Boolean)
            .collect::<Vec<_>>()
    );
}

#[test]
fn dictionary_interfaces_close_nested_key_value_pairs() {
    check(
        r#"
        $t=[Collections.Generic.Dictionary[Collections.Generic.IAlternateEqualityComparer[string,string],string]]
        $i=$t.GetInterface('IEnumerable`1')
        $i.GetGenericArguments().Length -eq 1
        $pair=$i.GetGenericArguments()[0]
        $pair.GetGenericArguments()[0].Equals($t.GetGenericArguments()[0])
        $pair.GetGenericArguments()[1].Equals([string])
        $t.IsAssignableTo($i)
        $i.IsAssignableFrom($t)
        $d=$t.GetInterface('IDictionary`2')
        $d.GetGenericArguments()[0].Equals($t.GetGenericArguments()[0])
        $d.GetInterface('IEnumerable`1').Equals($i)
        $t.GetInterface('ICollection`1').GetGenericArguments()[0].Equals($pair)
        $t.GetInterface('IReadOnlyCollection`1').GetGenericArguments()[0].Equals($pair)
        $t.MakeArrayType().IsAssignableTo($i.MakeArrayType())
        $t.IsAssignableTo([Collections.Generic.IEnumerable[object]])
    "#,
        &[
            true, true, true, true, true, true, true, true, true, true, false,
        ],
    );
}

#[test]
fn vectors_implement_interfaces_inside_compatible_wrappers() {
    check(
        r#"
        $t=[Collections.Generic.List[string]]
        $i=[Collections.Generic.IEnumerable[Collections.Generic.List[string]]]
        $v=$t.MakeArrayType()
        $v.IsAssignableTo($i)
        $v.MakeArrayType().IsAssignableTo($i.MakeArrayType())
        $i.MakeArrayType(2).IsAssignableFrom($v.MakeArrayType(2))
        $v.MakeArrayType(2).MakeArrayType().IsAssignableTo($i.MakeArrayType(2).MakeArrayType())
        $v.MakeArrayType().IsAssignableTo($i.MakeArrayType(1))
        $v.MakeArrayType(1).IsAssignableTo($i.MakeArrayType())
        $v.MakeArrayType(2).IsAssignableTo($i.MakeArrayType(3))
        $v.MakePointerType().IsAssignableTo($i.MakePointerType())
        $v.MakeByRefType().IsAssignableTo($i.MakeByRefType())
        $v.MakeArrayType().MakeByRefType().IsAssignableTo($i.MakeArrayType().MakeByRefType())
        $v.MakeArrayType().MakePointerType().IsAssignableTo($i.MakeArrayType().MakePointerType())
        $v.MakePointerType().MakeArrayType().IsAssignableTo($i.MakePointerType().MakeArrayType())
        $v.MakePointerType().MakeByRefType().IsAssignableTo($i.MakePointerType().MakeByRefType())
        $v.MakePointerType().MakePointerType().IsAssignableTo($i.MakePointerType().MakePointerType())
    "#,
        &[
            true, true, true, true, true, false, false, true, true, true, true, false, false, false,
        ],
    );
}

#[test]
fn vector_conversions_preserve_element_identity_and_exclude_boxing() {
    check(
        r#"
        $t=[Collections.Generic.List[Collections.Generic.IAlternateEqualityComparer[string,string]]]
        $d=[Collections.Generic.IList[string]].GetGenericTypeDefinition()
        $v=$t.MakeArrayType().MakeArrayType()
        $v.IsAssignableTo($d.MakeGenericType($t).MakeArrayType())
        $v.IsAssignableTo($d.MakeGenericType([object]).MakeArrayType())
        $v.IsAssignableTo($d.MakeGenericType([string]).MakeArrayType())
        $e=$t.GetMethod('GetEnumerator').ReturnType
        $s=$e.MakeArrayType().MakeArrayType()
        $s.IsAssignableTo($d.MakeGenericType($e).MakeArrayType())
        $s.IsAssignableTo($d.MakeGenericType([object]).MakeArrayType())
        $e.MakeArrayType(1).MakeArrayType().IsAssignableTo($d.MakeGenericType($e).MakeArrayType())
    "#,
        &[true, true, false, true, false, false],
    );
}

#[test]
fn nested_interfaces_retain_shared_arguments() {
    // Expanding the substituted key and value as strings would duplicate
    // this graph at each level, producing more than a trillion leaves.
    let script = format!(
        r#"
        $d=[Collections.Generic.Dictionary[string,string]].GetGenericTypeDefinition()
        $x=[Collections.Generic.IAlternateEqualityComparer[string,string]]
        $c=$x.GetGenericTypeDefinition()
        {}
        $t=$d.MakeGenericType($x,$x)
        $i=$t.GetInterface('IEnumerable`1')
        $i.GetGenericArguments()[0].GetGenericArguments()[0].Equals($x)
        $i.GetGenericArguments()[0].GetGenericArguments()[1].Equals($x)
        $t.IsAssignableTo($i)
        $t.MakeArrayType().IsAssignableTo($i.MakeArrayType())
    "#,
        "$x=$c.MakeGenericType($x,$x);".repeat(40)
    );
    check(&script, &[true; 4]);
}

#[test]
fn self_interfaces_bind_each_occurrence_of_the_receiver() {
    check(
        r#"
        $t=[Runtime.Intrinsics.Vector128[byte]]
        $i=$t.GetInterface('IAdditionOperators`3')
        $i.GetGenericArguments().Length -eq 3
        $i.GetGenericArguments()[0].Equals($t)
        $i.GetGenericArguments()[1].Equals($t)
        $i.GetGenericArguments()[2].Equals($t)
        $t.IsAssignableTo($i)
        $t.MakeArrayType().IsAssignableTo($i.MakeArrayType())
    "#,
        &[true, true, true, true, true, false],
    );
}

#[test]
fn nested_interface_maps_preserve_pointer_conventions() {
    check(
        r#"
        $d=[Collections.Generic.Dictionary[string,string]].GetGenericTypeDefinition()
        $p=[int].MakeFunctionPointerType(@([string]),$true).MakeArrayType()
        $q=[int].MakeFunctionPointerType(@([string]),$false).MakeArrayType()
        $t=$d.MakeGenericType($p,$q)
        $i=$t.GetInterface('IEnumerable`1')
        $pair=$i.GetGenericArguments()[0]
        $pair.GetGenericArguments()[0].Equals($p)
        $pair.GetGenericArguments()[1].Equals($q)
        $pair.GetGenericArguments()[0].Equals($q)
        $t.IsAssignableTo($i)
        $t.GetInterfaceMap($i).InterfaceType.Equals($i)
        $t.GetInterfaceMap($i).TargetMethods[0].ReturnType.GetGenericArguments()[0].Equals($pair)
    "#,
        &[true, true, false, true, true, true],
    );
}
