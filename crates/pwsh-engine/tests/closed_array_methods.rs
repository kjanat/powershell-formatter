//! PowerShell 7.7.1 probes for closed array storage and synthetic methods.
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::run;
use pwsh_engine::run_with_streams;
use pwsh_runtime::AssemblyId;
use pwsh_runtime::Session;
use pwsh_runtime::TypeId;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

type Record = Result<Value, &'static str>;

const SETUP: &str = r#"
    $l = ([ordered]@{}).Keys.SyncRoot
    $t = [Collections.Generic.IAlternateEqualityComparer[string,string]]
"#;

fn records(body: &str) -> Vec<Record> {
    let mut session = Session::default();
    let mut out = Vec::new();
    let flow = run_with_streams(&mut session, &format!("{SETUP}{body}"), |record| {
        out.push(
            record
                .map(|r| r.value().clone())
                .map_err(|e| e.stream_record().unwrap().0),
        );
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    assert_eq!(session.live_objects(), 0);
    out
}

fn text(s: impl Into<std::rc::Rc<str>>) -> Record {
    Ok(Value::String(s.into()))
}

#[test]
fn empty_struct_array_clear_does_not_require_a_representable_default() {
    assert_eq!(
        records(
            r#"
        $pair=[System.Collections.Generic.KeyValuePair`2].MakeGenericType([string],[int])
        $a=$l.ToArray($pair)
        $a.Clear()
        'cleared'
    "#
        ),
        [text("cleared")]
    );
}

#[test]
fn invoke_member_checks_the_closed_target_and_inherited_array_methods() {
    assert_eq!(
        records(
            r#"
        $a=$l.ToArray($t)
        $a.GetType().InvokeMember('GetLength',[Reflection.BindingFlags]'InvokeMethod',$null,$a,@(0))
        $a.GetType().InvokeMember('GetLength',[Reflection.BindingFlags]'InvokeMethod',$null,[byte[]](1,2),@(0))
        [string].InvokeMember('GetType',[Reflection.BindingFlags]'InvokeMethod',$null,42,@()).FullName
        [string].InvokeMember('ToString',[Reflection.BindingFlags]'InvokeMethod',$null,42,@())
        $def=[System.Collections.Generic.ICollection`1]
        $def.MakeGenericType([byte]).InvokeMember('get_Count','InvokeMethod',$null,[byte[]](1,2),@())
        $def.MakeGenericType([string]).InvokeMember('get_Count','InvokeMethod',$null,[byte[]](1,2),@())
        $a.GetType().InvokeMember('GetLength',[Reflection.BindingFlags]'InvokeMethod',$null,42,@(0))
    "#
        ),
        [
            Ok(Value::Int32(0)),
            Ok(Value::Int32(2)),
            text("System.Int32"),
            Err("TargetException"),
            Ok(Value::Int32(2)),
            Err("TargetException"),
            Err("TargetException")
        ]
    );
}

#[test]
fn ordinary_vectors_can_be_stored_in_closed_interface_arrays() {
    assert_eq!(
        records(
            r#"
        $null = $l.Add([byte[]](1, 2))
        $t = [System.Collections.Generic.IEnumerable`1].MakeGenericType([byte])
        $b = $l.ToArray($t)
        $b.GetType().GetElementType().Equals($t)
        $b[0].Length
        $c = $b.Clone()
        $c.SetValue([byte[]](3,4), 0)
        $c[0][0]
        $b[0][0]
        $c.SetValue([int[]](3,4), 0)
        $c[0][0]
    "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(2)),
            Ok(Value::Byte(3)),
            Ok(Value::Byte(1)),
            Err("InvalidCastException"),
            Ok(Value::Byte(3)),
        ]
    );
}

#[test]
fn methods_retain_the_closed_element_in_display_and_assembly_qualified_names() {
    let core = AssemblyId::CORE.name();
    let automation = AssemblyId::AUTOMATION.name();
    let element = format!(
        "System.Collections.Generic.IAlternateEqualityComparer`2[[System.String, {core}],[System.String, {core}]]"
    );
    let display = "System.Collections.Generic.IAlternateEqualityComparer[string,string]";
    let method = |arity: usize, tail: &str| {
        format!(
            "System.Management.Automation.PSMethod`1[[System.Management.Automation.MethodGroup`1[[System.Func`{arity}[[System.Int32, {core}],{tail}], {core}]], {automation}]]"
        )
    };
    let slot = format!("[{element}, {core}]");
    assert_eq!(
        records(
            r#"
        $a=$l.ToArray($t)
        $a.Get.OverloadDefinitions[0]
        $a.Set.OverloadDefinitions[0]
        $a.Address.OverloadDefinitions[0]
        $a.Get.GetType().FullName
        $a.Set.GetType().FullName
        $a.Address.GetType().FullName
        $u=[Collections.Generic.IAlternateEqualityComparer[Collections.Generic.List[int],string]]
        $l.ToArray($u).Get.OverloadDefinitions[0]
    "#
        ),
        [
            text(format!("{display} Get(int )")),
            text(format!("void Set(int , {display} )")),
            text(format!("{element}&, {core} Address(int )")),
            text(method(2, &slot)),
            text(method(
                3,
                &format!("{slot},[System.Management.Automation.VOID, {automation}]")
            )),
            text(method(
                2,
                &format!("[System.Management.Automation.PSReference`1[{slot}], {automation}]")
            )),
            text(
                "System.Collections.Generic.IAlternateEqualityComparer[System.Collections.Generic.List[int],string] Get(int )"
            ),
        ]
    );
}

#[test]
fn named_elements_keep_their_assembly_and_powershell_display_name() {
    let core = AssemblyId::CORE.name();
    let automation = AssemblyId::AUTOMATION.name();
    for (array, name, display) in [
        ("[bigint[]]@(1)", "System.Numerics.BigInteger", "bigint"),
        ("$l.ToArray([uri])", "System.Uri", "uri"),
    ] {
        let assembly = TypeId::lookup(name).unwrap().assembly().name();
        assert_eq!(
            records(&format!(
                r#"
                $a={array}
                $a.Get.OverloadDefinitions[0]
                $a.Address.OverloadDefinitions[0]
                $a.Get.GetType().FullName
            "#
            )),
            [
                text(format!("{display} Get(int )")),
                text(format!("{name}&, {assembly} Address(int )")),
                text(format!(
                    "System.Management.Automation.PSMethod`1[[System.Management.Automation.MethodGroup`1[[System.Func`2[[System.Int32, {core}],[{name}, {assembly}]], {core}]], {automation}]]"
                )),
            ],
            "{array}"
        );
    }
    assert_eq!(
        records("$l.ToArray([Collections.Generic.List[int]]).Get.OverloadDefinitions[0]"),
        [text("System.Collections.Generic.List[int] Get(int )")]
    );
}

#[test]
fn invoke_member_keeps_shared_graphs_and_synthetic_methods_check_budgets() {
    let setup = format!(
        "{SETUP}$d=$t.GetGenericTypeDefinition(); {} $a=$l.ToArray($t);",
        "$t=$d.MakeGenericType($t,$t);".repeat(12)
    );
    for operation in [
        "$a.Get.OverloadDefinitions",
        "$a.Set.ToString()",
        "$a.Address.OverloadDefinitions",
        "$a.Get.GetType().FullName",
        "$a.Set.GetType().FullName",
    ] {
        for resource in [Resource::StringUnits, Resource::HeapBytes] {
            let mut session = Session::default();
            session.set_execution_limits(ExecutionLimits {
                string_units: (resource == Resource::StringUnits).then_some(1024),
                heap_bytes: Some(65536),
                ..Default::default()
            });
            let source = format!(
                "{setup} $a.GetType().InvokeMember('GetLength','InvokeMethod',$null,$a,@(0)); {operation}"
            );
            let mut output = Vec::new();
            let err = run(&mut session, &source, |record| {
                output.push(record.value().clone());
                Continue(())
            })
            .unwrap_err();
            assert_eq!(output, [Value::Int32(0)], "{operation}: {err:?}");
            assert!(
                matches!(err,Error::ResourceLimit{resource:actual,..} if actual==resource),
                "{operation}: {err:?}"
            );
        }
    }
}

#[test]
fn materialized_length_includes_the_surrounding_method_signature() {
    // Measured on PowerShell 7.7.1, including spaces in the parameter list.
    for (operation, units) in [
        ("$a.Get.OverloadDefinitions[0]", 78usize),
        ("$a.Set.OverloadDefinitions[0]", 85),
        ("$a.Address.OverloadDefinitions[0]", 379),
        ("$a.Get.GetType().FullName", 768),
        ("$a.Set.GetType().FullName", 903),
        ("$a.Address.GetType().FullName", 913),
    ] {
        let source = format!("{SETUP}$a=$l.ToArray($t); {operation}.Length");
        for limit in [units - 1, units] {
            let mut session = Session::default();
            session.set_execution_limits(ExecutionLimits {
                string_units: Some(limit),
                ..Default::default()
            });
            let mut output = Vec::new();
            let result = run(&mut session, &source, |record| {
                output.push(record.value().clone());
                Continue(())
            });
            if limit == units {
                assert_eq!(result.unwrap(), Continue(()));
                assert_eq!(output, [Value::Int32(units as i32)]);
            } else {
                assert!(
                    matches!(
                        result,
                        Err(Error::ResourceLimit {
                            resource: Resource::StringUnits,
                            ..
                        })
                    ),
                    "{operation}: {result:?}"
                );
                assert!(output.is_empty());
            }
        }
    }
}

#[test]
fn function_pointer_arguments_distinguish_property_reads_from_explicit_calls() {
    assert_eq!(
        records(
            r#"
            $p=[int].MakeFunctionPointerType(@([string]),$true).MakeArrayType()
            $d=[Action[int]].GetGenericTypeDefinition().MakeGenericType($p)
            $a=$l.ToArray($d)
            $a.Get.OverloadDefinitions -eq $null
            $a.Set.OverloadDefinitions[0]
            $a.Get.get_OverloadDefinitions()
            $a.Set.ToString()
            $a.Address.OverloadDefinitions.Count
            $a.Get.GetType().FullName.Contains('System.Int32(System.String)[]')
        "#
        ),
        [
            Ok(Value::Boolean(true)),
            Err("NullArray"),
            Err("ExtendedTypeSystemException"),
            Err("ExtendedTypeSystemException"),
            Ok(Value::Int32(1)),
            Ok(Value::Boolean(true)),
        ]
    );
}
