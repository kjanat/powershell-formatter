use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::invoke_bound;
use pwsh_engine::run;
use pwsh_runtime::Retained;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn budget(bytes: usize) -> ExecutionLimits {
    ExecutionLimits {
        heap_bytes: Some(bytes),
        ..Default::default()
    }
}

fn evaluate(source: &str, bytes: usize) -> Result<Vec<Retained>, Error> {
    let mut session = Session::default();
    session.set_execution_limits(budget(bytes));
    let mut out = Vec::new();
    let flow = run(&mut session, source, |r| {
        out.push(r);
        Continue(())
    })?;
    assert_eq!(flow, Continue(()));
    Ok(out)
}

fn rejects(source: &str, bytes: usize) {
    let error = evaluate(source, bytes).unwrap_err();
    let Error::ResourceLimit {
        resource: Resource::HeapBytes,
        limit,
        span,
    } = error
    else {
        panic!("{source}: {error:?}")
    };
    assert_eq!(limit, bytes as u64);
    assert!(!span.text(source).is_empty());
}

#[test]
fn string_and_array_results_share_the_native_budget() {
    for source in [
        "'x'.PadLeft(50000).Length",
        "(1).ToString('D50000').Length",
        "('x'*256).Replace('x', ('a'*128)).Length",
        r#"("`n"*256).ReplaceLineEndings(('a'*128)).Length"#,
        "('a,'*1024).Split([char]',').Length",
        "('x'*2048).ToCharArray().Length",
        "[string].InvokeMember('','CreateInstance',$null,$null,@([char]'x',50000)).Length",
    ] {
        rejects(source, 16384);
        assert!(
            matches!(evaluate(source,1024*1024).unwrap()[0].value(),Value::Int32(n) if *n>=1024),
            "{source}"
        );
    }
}

#[test]
fn shared_signatures_expand_only_when_materialized() {
    for setup in [
        format!(
            "$p=[int]; {}",
            "$p=$p.MakeFunctionPointerType([type[]]@($p,$p));".repeat(9)
        ),
        format!(
            "$d=[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition(); $p=[string]; {}",
            "$p=$d.MakeGenericType($p,$p);".repeat(10)
        ),
    ] {
        assert_eq!(
            evaluate(&format!("{setup}$p.Equals($p)"), 32768).unwrap()[0].value(),
            &Value::Boolean(true)
        );
        rejects(&format!("{setup}$p.ToString()"), 32768);
    }
}

#[test]
fn repeated_member_access_charges_each_result_slot() {
    let source = format!("$x=@{{foo=7}}; {} $x.foo.Count", "$x=,$x*2;".repeat(12));
    rejects(&source, 32768);
    assert_eq!(
        evaluate(&source, 1024 * 1024).unwrap()[0].value(),
        &Value::Int32(4096)
    );
}

fn method(source: &str) -> (Session, Retained) {
    let mut session = Session::default();
    let mut method = None;
    let flow = run(&mut session, source, |r| {
        assert!(method.replace(r).is_none());
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    (session, method.unwrap())
}

#[test]
fn rejected_retained_mutations_do_not_change_storage() {
    for (source, args) in [
        ("@{}.Add", vec![Value::Int32(1), Value::Int32(2)]),
        (
            "([ordered]@{}).Insert",
            vec![Value::Int32(0), Value::Int32(1), Value::Int32(2)],
        ),
        (
            "([ordered]@{A=1}).Keys.SyncRoot.Add",
            vec![Value::Int32(42)],
        ),
        (
            "([ordered]@{A=1;B=2;C=3;D=4}).Keys.SyncRoot.Clone().Add",
            vec![Value::Int32(42)],
        ),
        (
            "'a'.ToUpper.OverloadDefinitions.Add",
            vec![Value::String("new".into())],
        ),
        (
            "([runtime.serialization.serializationinfo]::new([int],[runtime.serialization.formatterconverter]::new())).AddValue",
            vec![Value::String("new".into()), Value::Int32(42)],
        ),
    ] {
        let (mut session, member) = method(source);
        let before = session.heap_bytes();
        let mut usage = pwsh_runtime::HeapUsage::default();
        usage.values(&args);
        let bytes = before + usage.bytes();
        session.set_execution_limits(budget(bytes));
        let result = invoke_bound(&mut session, &member, &args);
        assert!(
            matches!(result,Err(Error::ResourceLimit{resource:Resource::HeapBytes,limit,..}) if limit==bytes as u64),
            "{source}: {result:?}"
        );
        assert_eq!(session.heap_bytes(), before, "{source}");
        session.set_execution_limits(budget(bytes + 16384));
        invoke_bound(&mut session, &member, &args).unwrap();
        assert!(session.heap_bytes() > before, "{source}");
    }
}

#[test]
fn retained_clones_fail_before_allocating_arena_slots() {
    for source in [
        "(1,2,3).Clone",
        "@{A=1;B=2;C=3}.Clone",
        "([ordered]@{A=1;B=2;C=3}).Keys.SyncRoot.GetRange(1,1).Clone",
        "([ordered]@{A=1;B=2;C=3}).Keys.SyncRoot.Clone().GetRange(1,1).Clone",
    ] {
        let (mut session, member) = method(source);
        let slots = session.slot_count();
        session.set_execution_limits(budget(session.heap_bytes()));
        let result = invoke_bound(&mut session, &member, &[]);
        assert!(
            matches!(
                result,
                Err(Error::ResourceLimit {
                    resource: Resource::HeapBytes,
                    ..
                })
            ),
            "{source}: {result:?}"
        );
        assert_eq!(session.slot_count(), slots, "{source}");
        session.set_execution_limits(budget(16384));
        assert!(invoke_bound(&mut session, &member, &[]).unwrap().is_some());
    }
}

#[test]
fn ordered_entries_and_cursors_preflight_lazy_storage() {
    for (source, args) in [
        (
            "$d=[ordered]@{A=1}; $d.set_Item",
            vec![Value::String("a".into()), Value::Int32(42)],
        ),
        (
            "([ordered]@{A=1}).Keys.SyncRoot.Insert",
            vec![Value::Int32(0), Value::Null],
        ),
        (
            "([ordered]@{A=1}).Keys.SyncRoot.RemoveAt",
            vec![Value::Int32(0)],
        ),
        (
            "([ordered]@{A=1}).Keys.SyncRoot.get_Item",
            vec![Value::Int32(0)],
        ),
        ("@{A=1}.GetEnumerator().MoveNext", vec![]),
        ("([ordered]@{A=1}).GetEnumerator().MoveNext", vec![]),
        (
            "([ordered]@{A=1}).Keys.SyncRoot.GetEnumerator().MoveNext",
            vec![],
        ),
    ] {
        let (mut probe, reference) = method(source);
        let baseline = probe.heap_bytes();
        invoke_bound(&mut probe, &reference, &args).unwrap();
        let delta = probe.heap_bytes().checked_sub(baseline).unwrap();
        assert!(delta > 0, "{source}");
        let (mut session, member) = method(source);
        let before = session.heap_bytes();
        session.set_execution_limits(budget(before + delta - 1));
        let result = invoke_bound(&mut session, &member, &args);
        assert!(
            matches!(
                result,
                Err(Error::ResourceLimit {
                    resource: Resource::HeapBytes,
                    ..
                })
            ),
            "{source}: {result:?}"
        );
        session.collect();
        assert_eq!(session.heap_bytes(), before, "{source}");
        session.set_execution_limits(budget(before + delta + 256));
        let value = invoke_bound(&mut session, &member, &args).unwrap();
        if source.ends_with(".MoveNext") {
            assert_eq!(value.unwrap().value(), &Value::Boolean(true));
        }
    }
}

#[test]
fn failed_culture_cache_misses_do_not_raise_the_session_floor() {
    let getter = "[cultureinfo]::GetCultureInfo('fr-FR')";
    for field in [
        "Parent",
        "TextInfo",
        "NumberFormat",
        "Calendar",
        "GetConsoleFallbackUICulture()",
        "Clone()",
    ] {
        let mut session = Session::default();
        assert_eq!(
            run(&mut session, getter, |_| Continue(())).unwrap(),
            Continue(())
        );
        let initial = session.heap_bytes();
        session.set_execution_limits(budget(initial + 32));
        let expr = format!("{getter}.{field}");
        let result = run(&mut session, &expr, |_| Continue(()));
        assert!(
            matches!(
                result,
                Err(Error::ResourceLimit {
                    resource: Resource::HeapBytes,
                    ..
                })
            ),
            "{field}: {result:?}"
        );
        session.collect();
        assert_eq!(session.heap_bytes(), initial, "{field}");
        session.set_execution_limits(budget(initial + 2048));
        assert_eq!(
            run(&mut session, &expr, |_| Continue(())).unwrap(),
            Continue(())
        );
        let after = session.heap_bytes();
        assert!(after > initial, "{field}");
        assert_eq!(
            run(&mut session, &expr, |_| Continue(())).unwrap(),
            Continue(())
        );
        assert_eq!(session.heap_bytes(), after, "{field}");
    }
}

#[test]
fn ordinal_serialization_preflights_the_type_before_mutating_the_record() {
    let source = "
        [StringComparer]::Ordinal.GetObjectData
        [Runtime.Serialization.SerializationInfo]::new([int],[Runtime.Serialization.FormatterConverter]::new())
        [Runtime.Serialization.StreamingContext]::new(1)
    ";
    let mut session = Session::default();
    let mut records = Vec::new();
    let flow = run(&mut session, source, |record| {
        records.push(record);
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    let [member, info, context] = records.as_slice() else {
        panic!("{records:?}")
    };
    let Value::Object(h) = *info.value() else {
        panic!("{info:?}")
    };
    let args = [info.value().clone(), context.value().clone()];
    let before = session.heap_bytes();
    session.set_execution_limits(budget(before));
    let result = invoke_bound(&mut session, member, &args);
    assert!(
        matches!(
            result,
            Err(Error::ResourceLimit {
                resource: Resource::HeapBytes,
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(session.heap_bytes(), before);
    let pwsh_runtime::Object::SerializationInfo(original) = session.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(original.object_type.as_ref(), "System.Int32");
    assert!(original.fields.is_empty());

    session.set_execution_limits(budget(before + 4096));
    invoke_bound(&mut session, member, &args).unwrap();
    let pwsh_runtime::Object::SerializationInfo(updated) = session.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(updated.object_type.as_ref(), "System.OrdinalComparer");
    assert_eq!(updated.fields.len(), 1);
    assert_eq!(updated.fields[0].value, Value::Boolean(false));
}

#[test]
fn chained_culture_getters_charge_every_memoized_child() {
    let source = format!(
        "$c=[cultureinfo]::GetCultureInfo('fr-FR'); $c{}",
        ".GetConsoleFallbackUICulture()".repeat(32)
    );
    for bytes in [1024, 1536, 2048] {
        let mut session = Session::default();
        session.set_execution_limits(budget(bytes));
        let result = run(&mut session, &source, |_| Continue(()));
        assert!(
            matches!(
                result,
                Err(Error::ResourceLimit {
                    resource: Resource::HeapBytes,
                    ..
                })
            ),
            "{result:?}"
        );
        let after = session.heap_bytes();
        assert!(
            after <= bytes,
            "session retained {after} bytes with a {bytes}-byte budget"
        );
        assert_eq!(
            run(&mut session, "1", |_| Continue(())).unwrap(),
            Continue(())
        );
        session.set_execution_limits(budget(16384));
        assert_eq!(
            run(&mut session, &source, |_| Continue(())).unwrap(),
            Continue(())
        );
        let complete = session.heap_bytes();
        assert!(complete > bytes);
        assert_eq!(
            run(&mut session, &source, |_| Continue(())).unwrap(),
            Continue(())
        );
        assert_eq!(session.heap_bytes(), complete);
    }
}
