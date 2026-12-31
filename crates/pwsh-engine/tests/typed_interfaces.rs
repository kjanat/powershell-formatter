//! TypeInfo and Type reflection over the same shared generic arguments.
use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn check<const N: usize>(body: &str, expected: [bool; N]) {
    let source = format!(
        r#"
        $arg = [Collections.Generic.IAlternateEqualityComparer[string,string]]
        $t = [Collections.Generic.List[Collections.Generic.IAlternateEqualityComparer[string,string]]]
        {body}
        "#
    );
    let mut session = Session::default();
    session.set_execution_limits(pwsh_engine::ExecutionLimits {
        heap_bytes: Some(32_768),
        string_units: Some(1024),
        ..Default::default()
    });
    let mut values = Vec::new();
    let flow = run(&mut session, &source, |record| {
        values.push(record.value().clone());
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    assert_eq!(values, expected.map(Value::Boolean));
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn implemented_interfaces_preserve_the_closed_element_type() {
    check(
        r#"
        $t.ImplementedInterfaces[0].GetGenericArguments()[0].Equals($arg)
        $t.get_ImplementedInterfaces()[2].Equals($t.GetInterface('IEnumerable`1'))
        $t.MakeArrayType().ImplementedInterfaces[-1].GetGenericArguments()[0].Equals($t)
        "#,
        [true; 3],
    );
}

#[test]
fn metadata_definition_ignores_arguments_but_distinguishes_arrays() {
    check(
        r#"
        $t.HasSameMetadataDefinitionAs($t)
        $t.GetGenericTypeDefinition().HasSameMetadataDefinitionAs($t)
        $t.HasSameMetadataDefinitionAs([Collections.Generic.List[string]])
        $t.HasSameMetadataDefinitionAs($arg)
        $t.HasSameMetadataDefinitionAs($t.MakeArrayType())
        $a = [Collections.Generic.List[string][]]
        $t.HasSameMetadataDefinitionAs($a)
        $a.HasSameMetadataDefinitionAs($t)
        $a.HasSameMetadataDefinitionAs($t.MakeArrayType())
        "#,
        [true, true, true, false, false, false, false, true],
    );
}

#[test]
fn function_pointers_share_array_metadata_only_in_the_same_module() {
    check(
        r#"
        $p = [int].MakeFunctionPointerType(@())
        $q = [ref].MakeFunctionPointerType(@())
        $p.HasSameMetadataDefinitionAs($p)
        $p.HasSameMetadataDefinitionAs([int[]])
        $p.HasSameMetadataDefinitionAs($t.MakeArrayType())
        $p.HasSameMetadataDefinitionAs([int])
        $p.HasSameMetadataDefinitionAs($q)
        [ref].MakeArrayType().HasSameMetadataDefinitionAs($p)
        [ref].MakeArrayType().HasSameMetadataDefinitionAs($q)
        $q.HasSameMetadataDefinitionAs([ref].MakeArrayType())
        "#,
        [true, true, true, false, false, false, true, true],
    );
}

#[test]
fn assignability_converts_string_arguments_to_types() {
    check(
        r#"
        $t.IsAssignableTo('object')
        $t.IsAssignableTo('Collections.IEnumerable')
        $t.IsAssignableTo('int')
        "#,
        [true, true, false],
    );
}

#[test]
fn member_lookup_preserves_shared_parameter_and_result_types() {
    check(
        r#"
        $t.GetMethod('Add', [type[]]@($arg)).DeclaringType.Equals($t)
        $t.GetProperty('Item', $arg).PropertyType.Equals($arg)
        $i = $t.GetInterface('IEnumerable`1')
        $t.GetConstructor([type[]]@($i)).DeclaringType.Equals($t)
        $a = $t.MakeArrayType()
        $a.GetMethod('Set', [type[]]@([int], $t)).DeclaringType.Equals($a)
        $null -eq $t.GetMethod('Add', [type[]]@($t))
        $null -eq $t.GetProperty('Item', $t)
        "#,
        [true; 6],
    );
}

#[test]
fn closed_member_lookups_keep_function_pointer_calling_conventions() {
    check(
        r#"
        $p = [int].MakeFunctionPointerType(@(), $true)
        $a = $p.MakeArrayType()
        $t = $t.GetGenericTypeDefinition().MakeGenericType($a)
        $t.GetMethod('get_Item').ReturnType.GetElementType().Equals($p)
        $t.GetMethod('Add', [type[]]@($a)).DeclaringType.Equals($t)
        $t.GetProperty('Item', $a).PropertyType.Equals($a)
        $managed = [int].MakeFunctionPointerType(@()).MakeArrayType()
        $null -eq $t.GetMethod('Add', [type[]]@($managed))
        $t.GetDeclaredMethod('ToArray').ReturnType.GetElementType().Equals($a)
        $t.GetMethod('FindAll').ReturnType.Equals($t)
        $t.GetMethod('GetEnumerator').ReturnType.GetGenericArguments()[0].Equals($a)
        $t.GetMethod('Add').ToString().Equals('Void Add(System.Int32()[])')
        $a.GetMethod('Get').ReturnType.Equals($p)
        $a.GetMethod('Set').ToString().Equals('Void Set(Int32, System.Int32())')
        $a.GetMethod('Address').ReturnType.GetElementType().Equals($p)
        "#,
        [true; 11],
    );
}

#[test]
fn method_lookup_keeps_large_input_types_shared() {
    check(
        &format!(
            r#"
            $d = $arg.GetGenericTypeDefinition()
            {}
            [object].GetMethod('Equals', [type[]]@($arg)).Name.Equals('Equals')
            $t = $t.GetGenericTypeDefinition().MakeGenericType($arg)
            $t.GetMethod('Add', [type[]]@($arg)).DeclaringType.Equals($t)
            $t.GetProperty('Item', $arg).PropertyType.Equals($arg)
            $t.GetMethod('ToArray').ReturnType.GetElementType().Equals($arg)
            $t.MakeArrayType().GetMethod('Get').ReturnType.Equals($t)
            "#,
            "$arg = $d.MakeGenericType($arg,$arg);".repeat(14)
        ),
        [true; 5],
    );
}

#[test]
fn inherited_array_methods_keep_their_own_type_parameters() {
    check(
        r#"
        $a = $t.MakeArrayType()
        $m = $a.GetMethod('Empty',[Reflection.BindingFlags]'Static,Public,FlattenHierarchy')
        $m.ToString().Equals('T[] Empty[T]()')
        $m.DeclaringType.Equals([array])
        $m.ReflectedType.Equals($a)
        $m.ReturnType.ToString().Equals('T[]')
        $m.ReturnType.GetElementType().IsGenericParameter
        "#,
        [true; 5],
    );
}

#[test]
fn method_type_parameters_are_shared_across_closed_receivers() {
    check(
        r#"
        $a = [Collections.Generic.List[int]].GetMethod('ConvertAll').ReturnType.GetGenericArguments()[0]
        $b = [Collections.Generic.List[string]].GetMethod('ConvertAll').ReturnType.GetGenericArguments()[0]
        $c = $t.GetMethod('ConvertAll').ReturnType.GetGenericArguments()[0]
        $a.Equals($b)
        $a.Equals($c)
        $a.DeclaringType.IsGenericTypeDefinition
        $c.DeclaringType.Equals($t.GetGenericTypeDefinition())
        "#,
        [true; 4],
    );
}
