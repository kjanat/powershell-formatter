//! Constructor and serialization behavior observed in PowerShell 7.7.1.
use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn outputs(script: &str) -> Vec<Value> {
    let mut session = Session::default();
    session.set_culture("tr-TR");
    let mut output = Vec::new();
    assert_eq!(
        run(&mut session, script, |item| {
            output.push(item.value().clone());
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    output
}

#[test]
fn constructors_and_views_use_the_selected_string_comparer() {
    for ty in ["hashtable", "Collections.Specialized.OrderedDictionary"] {
        let script = r#"
            $plain = [TYPE]::new()
            $plain.Add('i', 1)
            $plain.Contains('I')
            $plain.Contains('i')
            $ord = [TYPE]::new([StringComparer]::OrdinalIgnoreCase)
            $ord.Add('I', 1)
            $ord.Contains('i')
            $ord.Contains('ı')
            $turkish = [TYPE]::new(10,[StringComparer]::CurrentCultureIgnoreCase)
            $turkish.Add('I', 1)
            $turkish.Contains('ı')
            $turkish.Contains('i')
            $invariant = [TYPE]::new([StringComparer]::InvariantCultureIgnoreCase)
            $invariant.Add('I', 1)
            $invariant.Contains('ı')
            $invariant.Contains('i')
            $ctx=[Runtime.Serialization.StreamingContext]::new(1)
            $f=[Runtime.Serialization.FormatterConverter]::new()
            $info=[Runtime.Serialization.SerializationInfo]::new([int],$f)
            $turkish.GetObjectData($info,$ctx)
            $info.GetValue('KeyComparer',[object]).Equals('ı','I')
        "#
        .replace("TYPE", ty);
        assert_eq!(
            outputs(&script),
            [false, true, true, false, true, false, false, true, true].map(Value::Boolean)
        );
    }
}

#[test]
fn default_hashtable_serializes_legacy_comparer_fields() {
    assert_eq!(
        outputs(
            r#"
        $h=[hashtable]::new()
        $ctx=[Runtime.Serialization.StreamingContext]::new(1)
        $f=[Runtime.Serialization.FormatterConverter]::new()
        $info=[Runtime.Serialization.SerializationInfo]::new([int],$f)
        $h.GetObjectData($info,$ctx)
        $info.MemberCount
        $info.GetValue('Comparer',[object])
        $info.GetValue('HashCodeProvider',[object])
    "#
        ),
        [Value::Int32(7), Value::Null, Value::Null]
    );
}

#[test]
fn copy_constructor_rebinds_keys_while_clone_preserves_the_source_comparer() {
    assert_eq!(
        outputs(
            r#"
        $source = @{i=1}
        $case = [hashtable]::new($source)
        $case.Contains('I')
        $folded = [hashtable]::new($case,[stringcomparer]::OrdinalIgnoreCase)
        $folded.Contains('I')
        $case.Clone().Contains('I')
        $folded.Clone().Contains('I')
        $case.Remove('i')
        $source.Contains('i')
        $folded.Contains('i')
    "#
        ),
        [false, true, false, true, true, true].map(Value::Boolean)
    );
}

#[test]
fn ordered_dictionary_defers_capacity_errors_until_storage_is_needed() {
    let mut session = Session::default();
    let mut events = Vec::new();
    let script = r#"
        $h = [ordered]::new(-1,[StringComparer]::Ordinal)
        $h.Count
        $h.Contains('x')
        $h.Clear()
        $h.AsReadOnly().Count
        $h.GetEnumerator()
        $h.Add('x',1)
        $h.Insert(0,'x',1)
        $h.set_Item('x',1)
        $h.get_Keys()
        $h.Count
        [hashtable]::new(-1)
    "#;
    assert_eq!(
        pwsh_engine::run_with_streams(&mut session, script, |event| {
            events.push(
                event
                    .map(|v| v.value().clone())
                    .map_err(|e| e.stream_record().unwrap().0),
            );
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    let range = || Err("ArgumentOutOfRangeException");
    assert_eq!(
        events,
        [
            Ok(Value::Int32(0)),
            Ok(Value::Boolean(false)),
            Ok(Value::Int32(0)),
            range(),
            range(),
            range(),
            range(),
            range(),
            Ok(Value::Int32(0)),
            range()
        ]
    );
}
