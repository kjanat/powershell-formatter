//! Shared type and member metadata crossing the native adapter boundary.
use pwsh_engine::Error;
use pwsh_engine::Event;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::execute;
use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

const SETUP: &str = "$t=[Collections.Generic.IAlternateEqualityComparer[string,string]];";
fn eval(script: &str, limits: ExecutionLimits) -> Result<Vec<Value>, Error> {
    let mut session = Session::default();
    session.set_execution_limits(limits);
    let mut output = vec![];
    let result = run(&mut session, &format!("{SETUP}{script}"), |record| {
        output.push(record.value().clone());
        Continue(())
    });
    assert_eq!(session.live_objects(), 0);
    assert_eq!(result?, Continue(()));
    Ok(output)
}

#[test]
fn shared_serialization_types_round_trip_as_types() {
    let values = eval(
        r#"
        $null -eq [cultureinfo]::InvariantCulture.GetFormat($t)
        $f=[Runtime.Serialization.FormatterConverter]::new()
        $i=[Runtime.Serialization.SerializationInfo]::new($t,$f)
        $i.ObjectType.Equals($t)
        $i.FullTypeName.Equals($t.FullName)
        $i.AssemblyName.Equals($t.Assembly.FullName)
        $i.SetType([int])
        $i.SetType($t)
        $i.ObjectType.Equals($t)
        $i.AddValue('typed',42,$t)
        $i.GetValue('typed',$t)
        $e=$i.GetEnumerator()
        $e.MoveNext()
        $e.ObjectType.Equals($t)
        $p=[int].MakeFunctionPointerType(@(),$true)
        $i.SetType($p)
        $i.ObjectType.Equals($p)
        $null -eq $i.FullTypeName
    "#,
        ExecutionLimits::default(),
    )
    .unwrap();
    let mut expected = vec![Value::Boolean(true); 10];
    expected[5] = Value::Int32(42);
    assert_eq!(values, expected);
}

#[test]
fn collection_cast_substitutes_each_metadata_template() {
    let script = "$m=$t.GetMethods()[0]; [string]@($m,$m)";
    let method = "Boolean Equals(System.String, System.String)";
    assert_eq!(
        eval(script, Default::default()).unwrap(),
        [Value::String(format!("{method} {method}").into())]
    );
    assert!(matches!(
        eval(
            script,
            ExecutionLimits {
                string_units: Some(70),
                ..Default::default()
            }
        ),
        Err(Error::ResourceLimit {
            resource: Resource::StringUnits,
            ..
        })
    ));
}

fn shared(depth: usize) -> String {
    format!(
        "$d=$t.GetGenericTypeDefinition();{}",
        "$t=$d.MakeGenericType($t,$t);".repeat(depth)
    )
}

#[test]
fn serialization_preserves_sharing_until_full_name_is_requested() {
    let setup = format!(
        "{} $i=[Runtime.Serialization.SerializationInfo]::new($t,[Runtime.Serialization.FormatterConverter]::new()); $i.AddValue('typed',42,$t);",
        shared(20)
    );
    let limits = ExecutionLimits {
        string_units: Some(512),
        heap_bytes: Some(32_768),
        ..Default::default()
    };
    let inspect = format!(
        r#"
        {setup}
        $i.ObjectType.Equals($t)
        $i.GetValue('typed',$t)
        $null -eq [cultureinfo]::InvariantCulture.GetFormat($t)
    "#
    );
    assert_eq!(
        eval(&inspect, limits).unwrap(),
        [Value::Boolean(true), Value::Int32(42), Value::Boolean(true)]
    );
    assert!(matches!(
        eval(&format!("{setup}$i.FullTypeName"), limits),
        Err(Error::ResourceLimit {
            resource: Resource::StringUnits,
            ..
        })
    ));
}

#[test]
fn simultaneous_progress_fields_charge_each_rendered_member() {
    let setup = format!("{SETUP}{}$m=$t.GetMethods()[0];", shared(8));
    let attempt = |status: &str, budget: usize| {
        let mut session = Session::default();
        session.set_execution_limits(ExecutionLimits {
            heap_bytes: Some(budget),
            ..Default::default()
        });
        let mut len = 0;
        let result = execute(
            &mut session,
            &format!("{setup}Write-Progress -Activity $m -Status {status}"),
            &[],
            |_, event| {
                let Event::Progress(progress) = event else {
                    panic!("{event:?}")
                };
                len = progress.activity.as_ref().unwrap().len();
                Continue(())
            },
        );
        assert_eq!(session.live_objects(), 0);
        result.map(|_| len)
    };
    let len = attempt("$m", usize::MAX).unwrap();
    assert!(len > 16_000);
    assert_eq!(attempt("'ok'", len * 3).unwrap(), len);
    assert!(matches!(
        attempt("$m", len * 3),
        Err(Error::ResourceLimit {
            resource: Resource::HeapBytes,
            ..
        })
    ));
}

#[test]
fn implicit_array_field_type_and_conversion_preserve_the_signature() {
    let source = format!(
        r#"
        {}
        $f=[Runtime.Serialization.FormatterConverter]::new()
        $i=[Runtime.Serialization.SerializationInfo]::new($t,$f)
        $a=([ordered]@{{}}).Keys.SyncRoot.ToArray($t)
        $i.AddValue('a',$a)
        $e=$i.GetEnumerator()
        $e.MoveNext()
        $e.ObjectType.Equals($a.GetType())
        $i.GetValue('a',$a.GetType()).Length
        $f.Convert($a,$a.GetType()).GetType().Equals($a.GetType())
    "#,
        shared(16)
    );
    let limits = ExecutionLimits {
        string_units: Some(512),
        heap_bytes: Some(32_768),
        ..Default::default()
    };
    assert_eq!(
        eval(&source, limits).unwrap(),
        [
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Int32(0),
            Value::Boolean(true)
        ]
    );
}

#[test]
fn incompatible_serialized_value_reports_the_actual_target() {
    let setup = "$i=[Runtime.Serialization.SerializationInfo]::new([int],[Runtime.Serialization.FormatterConverter]::new()); $i.AddValue('x',1); $i.GetValue('x',$t)";
    let error = eval(setup, Default::default()).unwrap_err();
    let Error::Invocation { id, message, .. } = error else {
        panic!("{error:?}")
    };
    assert_eq!(id, "InvalidCastException");
    assert!(message.contains("Invalid cast from 'System.Int32' to 'System.Collections.Generic.IAlternateEqualityComparer`2[[System.String,"),"{message}");
    let limits = ExecutionLimits {
        string_units: Some(256),
        ..Default::default()
    };
    assert!(matches!(
        eval(&format!("{}{setup}", shared(18)), limits),
        Err(Error::ResourceLimit {
            resource: Resource::StringUnits,
            ..
        })
    ));
}
