//! PowerShell 7.7.1 distinguishes boxing a struct from reference variance.
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

const ARGUMENT: &str = "$t=[Collections.Generic.IAlternateEqualityComparer[string,string]]";
const STRUCT: &str = r#"
    $list=[Collections.Generic.List[int]].GetGenericTypeDefinition().MakeGenericType($t)
    $e=$list.GetMethod('GetEnumerator').ReturnType
    $d=[Nullable[int]].GetGenericTypeDefinition()
    $n=$d.MakeGenericType($e)
"#;

fn evaluate(source: &str, units: usize) -> Result<Vec<Value>, Error> {
    let mut session = Session::default();
    session.set_execution_limits(ExecutionLimits {
        string_units: Some(units),
        ..Default::default()
    });
    let mut values = Vec::new();
    let flow = run(&mut session, source, |record| {
        values.push(record.value().clone());
        Continue(())
    })?;
    assert_eq!(flow, Continue(()));
    Ok(values)
}

fn check<const N: usize>(body: &str, expected: [bool; N]) {
    assert_eq!(
        evaluate(&format!("{ARGUMENT}{STRUCT}{body}"), 1024).unwrap(),
        expected.map(Value::Boolean),
    );
}

#[test]
fn nullable_reflection_reads_the_underlying_struct() {
    check(
        r#"
        $n.GetNullableUnderlyingType().Equals($e)
        $n.GetNullableUnderlyingType().GetGenericArguments()[0].Equals($t)
        $null -eq $n.MakeArrayType().GetNullableUnderlyingType()
        $null -eq $n.MakeByRefType().GetNullableUnderlyingType()
        $null -eq $e.GetNullableUnderlyingType()
        $d.GetNullableUnderlyingType().Equals($d.GetGenericArguments()[0])
        [Nullable[int]].GetNullableUnderlyingType().Equals([int])
        "#,
        [true; 7],
    );
}

#[test]
fn nullable_accepts_only_its_exact_underlying_type() {
    check(
        r#"
        $n.IsAssignableFrom($e)
        $e.IsAssignableTo($n)
        $n.IsAssignableFrom($list)
        $e.IsAssignableFrom($n)
        $n.MakeArrayType().IsAssignableFrom($e.MakeArrayType())
        [int].IsAssignableTo([Nullable[int]])
        [Nullable[int]].IsAssignableFrom([uint])
        [Nullable[int][]].IsAssignableFrom([int[]])
        $d.IsAssignableFrom($d.GetGenericArguments()[0])
        "#,
        [true, true, false, false, false, true, false, false, false],
    );
}

#[test]
fn generic_variance_allows_references_and_rejects_boxing() {
    check(
        r#"
        $objects=[Collections.Generic.IEnumerable[object]]
        $i=$objects.GetGenericTypeDefinition()
        $objects.IsAssignableFrom($i.MakeGenericType($e))
        $i.MakeGenericType($n).IsAssignableTo($objects)
        $objects.IsAssignableFrom($i.MakeGenericType($list))
        $i.MakeGenericType($e.MakeArrayType()).IsAssignableTo($objects)
        $c=$t.GetGenericTypeDefinition()
        $base=$c.MakeGenericType([object],[string])
        $base.IsAssignableTo($c.MakeGenericType($e,[string]))
        $base.IsAssignableTo($c.MakeGenericType($list,[string]))
        "#,
        [false, false, true, true, false, true],
    );
}

#[test]
fn vector_interfaces_accept_exact_struct_elements_and_reference_covariance() {
    check(
        r#"
        $a=$e.MakeArrayType()
        $ie=$e.GetInterface('IEnumerator`1')
        $i=[Collections.Generic.IEnumerable[object]].GetGenericTypeDefinition()
        $e.IsAssignableTo($ie)
        $i.MakeGenericType($e).IsAssignableFrom($a)
        $a.IsAssignableTo($i.MakeGenericType($ie))
        $a.IsAssignableTo($ie.MakeArrayType())
        [Collections.Generic.IEnumerable[object]].IsAssignableFrom($a)
        [Collections.Generic.IList[object]].IsAssignableFrom($a)
        [Collections.Generic.IList[object]].IsAssignableFrom($list.MakeArrayType())
        [Collections.Generic.IEnumerable[object]].IsAssignableFrom($a.MakeArrayType())
        $a.MakeArrayType().IsAssignableTo($i.MakeGenericType($ie.MakeArrayType()))
        "#,
        [true, true, false, false, false, false, true, true, false],
    );
}

#[test]
fn nested_type_names_keep_the_declaring_type_arity() {
    let name = "System.Collections.Generic.List`1+Enumerator[System.Collections.Generic.IAlternateEqualityComparer[string,string]]";
    let wrapped = format!("System.Nullable[{name}]");
    let source = format!("{ARGUMENT}{STRUCT}[string]$e; [string]$n; [string]$e.MakeArrayType()");
    assert!(matches!(
        evaluate(&source, wrapped.len() - 1),
        Err(Error::ResourceLimit {
            resource: Resource::StringUnits,
            ..
        })
    ));
    assert_eq!(
        evaluate(&source, wrapped.len()).unwrap(),
        [
            Value::String(name.into()),
            Value::String(wrapped.into()),
            Value::String(format!("{name}[]").into()),
        ],
    );
}

#[test]
fn nullable_and_variance_checks_keep_deep_struct_arguments_shared() {
    let wrappers = "$t=$c.MakeGenericType($t,$t);".repeat(64);
    let script = format!(
        "{ARGUMENT}; $c=$t.GetGenericTypeDefinition(); {wrappers}{STRUCT}
         $n.GetNullableUnderlyingType().Equals($e)
         $e.IsAssignableTo($n)
         [Collections.Generic.IEnumerable[object]].IsAssignableFrom($e.MakeArrayType())"
    );
    assert_eq!(
        evaluate(&script, 128).unwrap(),
        [true, true, false].map(Value::Boolean)
    );
}

#[test]
fn instance_checks_preserve_the_array_type_and_its_vector_interfaces() {
    let source = format!(
        "{ARGUMENT}
         $other=$t.MakeArrayType()
         $d=$t.GetGenericTypeDefinition()
         {}
         $a=([ordered]@{{}}).Keys.SyncRoot.ToArray($t)
         $i=[Collections.Generic.IEnumerable[object]].GetGenericTypeDefinition().MakeGenericType($t)
         $a.GetType().IsInstanceOfType($a)
         $i.IsInstanceOfType($a)
         [object[]].IsInstanceOfType($a)
         [array].IsInstanceOfType($a)
         $other.IsInstanceOfType($a)
         $t.IsInstanceOfType($a)
         $i.IsInstanceOfType($null)",
        "$t=$d.MakeGenericType($t,$t);".repeat(32)
    );
    assert_eq!(
        evaluate(&source, 128).unwrap(),
        [true, true, true, true, false, false, false].map(Value::Boolean),
    );
}

#[test]
fn named_generic_sources_participate_in_shared_contravariance() {
    check(
        r#"
        $source = [Collections.Generic.IComparer[object]]
        $def = $source.GetGenericTypeDefinition()
        $target = $def.MakeGenericType($t)
        $source.IsAssignableTo($target)
        $target.IsAssignableFrom($source)
        $target.IsAssignableTo($source)
        $source.IsAssignableTo($def.MakeGenericType($e))
        $source.MakeArrayType().IsAssignableTo($target.MakeArrayType())
        $source.MakeArrayType(2).IsAssignableTo($target.MakeArrayType())
        $target.IsAssignableFrom([Collections.Generic.Comparer[object]])
        $target.IsAssignableFrom([string])
        "#,
        [true, true, false, false, true, false, true, false],
    );
}

#[test]
fn equality_comparers_inherit_contravariance_but_cannot_box_elements() {
    check(
        r#"
        $source = [Collections.Generic.IEqualityComparer[object]]
        $def = $source.GetGenericTypeDefinition()
        $target = $def.MakeGenericType($t)
        $base = [Collections.Generic.EqualityComparer[object]]
        $base.IsAssignableTo($target)
        $source.IsAssignableTo($target)
        $target.IsAssignableTo($source)
        $base.IsAssignableTo($def.MakeGenericType($e))
        "#,
        [true, true, false, false],
    );
}
