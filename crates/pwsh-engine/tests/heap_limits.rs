//! Exercise the budget through public embedding APIs and persistent host roots.
use pwsh_engine::CompiledScript;
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::execute;
use pwsh_engine::invoke_bound;
use pwsh_engine::run;
use pwsh_runtime::HeapUsage;
use pwsh_runtime::Retained;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Break;
use std::ops::ControlFlow::Continue;

fn set(session: &mut Session, n: usize) {
    session.set_execution_limits(ExecutionLimits {
        heap_bytes: Some(n),
        ..Default::default()
    });
}
fn eval(s: &mut Session, source: &str) -> Result<Vec<Retained>, Error> {
    let mut values = Vec::new();
    let flow = run(s, source, |r| {
        values.push(r);
        Continue(())
    })?;
    assert_eq!(flow, Continue(()));
    Ok(values)
}

fn rejected<T: std::fmt::Debug>(r: Result<T, Error>, n: usize) {
    match r {
        Err(
            err @ Error::ResourceLimit {
                resource: Resource::HeapBytes,
                limit,
                ..
            },
        ) => {
            assert_eq!(limit, n as u64);
            assert!(err.stream_record().is_none());
        }
        other => panic!("expected a heap error at {n}, got {other:?}"),
    }
}

#[test]
fn aggregate_is_per_session_and_survives_changes_to_policy() {
    let mut s = Session::default();
    let record = eval(&mut s, "'abc'").unwrap().pop().unwrap();
    let clone = record.clone();
    let cost = s.heap_bytes();
    assert_eq!(cost, 2 * size_of::<usize>() + 6);
    drop(record);
    let code = CompiledScript::parse("'xyz'").unwrap();
    let twice = 2 * cost;
    set(&mut s, twice - 1);
    rejected(
        code.execute(&mut s, &[], |_, _| panic!("over-budget delivery")),
        twice - 1,
    );
    assert_eq!(s.heap_bytes(), cost);
    let mut independent = Session::default();
    set(&mut independent, cost);
    assert_eq!(
        code.execute(&mut independent, &[], |frame, _| {
            assert_eq!(frame.heap_bytes(), cost);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    set(&mut s, twice);
    let mut second = None;
    assert_eq!(
        code.execute(&mut s, &[], |frame, v| {
            assert_eq!(frame.heap_bytes(), twice);
            second = Some(v);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(s.heap_bytes(), twice);
    drop(second);
    set(&mut s, 0);
    rejected(eval(&mut s, "42"), 0);
    drop(clone);
    assert_eq!(s.heap_bytes(), 0);
    assert_eq!(eval(&mut s, "42").unwrap()[0].value(), &Value::Int32(42));
    rejected(eval(&mut s, "@{}"), 0);
    s.set_execution_limits(ExecutionLimits::default());
    assert_eq!(
        eval(&mut s, "'xyz'").unwrap()[0].value(),
        &Value::String("xyz".into())
    );
}

#[test]
fn aliased_records_share_one_charge_until_the_last_root_dies() {
    let mut session = Session::default();
    let outputs = eval(&mut session, "$x='a'*100; $x; $x; $x").unwrap();
    let bytes = session.heap_bytes();
    assert_eq!(bytes, 2 * size_of::<usize>() + 200);
    set(&mut session, bytes);
    assert_eq!(eval(&mut session, "1").unwrap().len(), 1);
    rejected(eval(&mut session, "'b'"), bytes);
    drop(outputs);
    assert_eq!(session.heap_bytes(), 0);
}

#[test]
fn simultaneous_operands_locals_and_arguments_share_a_single_allowance() {
    for source in [
        "$a='x'*3000; $b='y'*3000; 1",
        "('x'*3000).Equals('x'*3000)",
        "function F($x,$y) { 1 }; F ('x'*3000) ('y'*3000)",
        "Write-Progress -Activity ('x'*3000) -Status ('y'*3000)",
        "function F { F }; F",
        "$a=@{};$a.self=$a; $a.a='x'*3000;$a.b='y'*3000;1",
        "$x=1..1000000 | % { $_ }; 1",
        "$x=1..1000000; 1",
        "$x=if(1){'x'*3000; 'y'*3000}; 1",
    ] {
        let mut s = Session::default();
        set(&mut s, 10000);
        rejected(
            execute(&mut s, source, &[], |_, _| {
                panic!("unexpected delivery for {source}")
            }),
            10000,
        );
        assert_eq!(s.live_objects(), 0, "{source}");
        assert_eq!(s.heap_bytes(), 0, "{source}");
    }
}

#[test]
fn streamed_values_and_reclaimed_objects_do_not_use_a_cumulative_budget() {
    let mut s = Session::default();
    set(&mut s, 0);
    let mut count = 0;
    let flow = execute(&mut s, "1..20000", &[], |_, _| {
        count += 1;
        Continue(())
    })
    .unwrap();
    assert_eq!((flow, count), (Continue(()), 20000));
    set(&mut s, 8192);
    let code = CompiledScript::parse("1..40 | % { $t=@{}; $t.self=$t; $t.text='x'*600; $t.Count }")
        .unwrap();
    for _ in 0..10 {
        let mut seen = 0;
        assert_eq!(
            code.execute(&mut s, &[], |f, _| {
                assert!(f.heap_bytes() <= 8192);
                seen += 1;
                Continue(())
            })
            .unwrap(),
            Continue(())
        );
        assert_eq!(seen, 40);
        assert_eq!(s.heap_bytes(), 0);
    }
    let flow = code.execute(&mut s, &[], |_, _| Break(())).unwrap();
    assert_eq!(flow, Break(()));
    assert_eq!(s.heap_bytes(), 0);
    let err = eval(&mut s, "$a=@{};$a.a=$a;throw $a").unwrap_err();
    assert!(matches!(err, Error::Throw { .. }));
    assert!(s.heap_bytes() > 0);
    drop(err);
    s.collect();
    assert_eq!(s.heap_bytes(), 0);
}

#[test]
fn bound_calls_check_arguments_together_and_release_rejected_results() {
    let mut s = Session::default();
    let method = eval(&mut s, "'a'.Replace").unwrap().pop().unwrap();
    let cost = s.heap_bytes();
    let a = Value::String("a".repeat(100).into());
    let b = Value::String("b".repeat(100).into());
    let mut usage = HeapUsage::default();
    usage.value(&a);
    let budget = cost + usage.bytes();
    set(&mut s, budget);
    rejected(invoke_bound(&mut s, &method, &[a.clone(), b]), budget);
    assert_eq!(s.heap_bytes(), cost);
    set(&mut s, cost - 1);
    rejected(invoke_bound(&mut s, &method, &[]), cost - 1);
    set(&mut s, cost + 1024);
    let out = invoke_bound(&mut s, &method, &[a.clone(), a])
        .unwrap()
        .unwrap();
    assert_eq!(out.value(), &Value::String("a".into()));
    drop(out);
    drop(method);
    s.collect();
    assert_eq!(s.heap_bytes(), 0);
}

#[test]
fn signature_graphs_are_charged_by_unique_node_without_expansion() {
    use pwsh_runtime::TypeRef;
    use pwsh_runtime::TypeSignature;
    let mut v = TypeRef::Named("System.Int32".into());
    let mut prior = 0;
    for i in 1..=64 {
        v = TypeRef::Signature(TypeSignature::function_pointer(
            v.clone().try_into().unwrap(),
            vec![v.clone().try_into().unwrap(), v.try_into().unwrap()],
            pwsh_runtime::CallingConvention::Managed,
        ));
        let mut usage = HeapUsage::default();
        let value = Value::from(v.clone());
        usage.value(&value);
        let once = usage.bytes();
        usage.value(&value);
        assert_eq!(usage.bytes(), once);
        assert!(once > prior && once < i * 1024);
        prior = once;
    }
    let mut s = Session::default();
    let r = s.frame().retain(v.into()).unwrap();
    assert_eq!(s.heap_bytes(), prior);
    set(&mut s, prior - 1);
    rejected(eval(&mut s, "1"), prior - 1);
    drop(r);
    assert_eq!(s.heap_bytes(), 0);
}

#[test]
fn rejected_cache_growth_does_not_poison_future_executions() {
    let source = "[cultureinfo]::GetCultureInfo('fr-FR')";
    let mut s = Session::default();
    let growth = s.frame().cached_culture_growth("fr-FR");
    set(&mut s, growth - 1);
    rejected(eval(&mut s, source), growth - 1);
    assert_eq!(s.heap_bytes(), 0);
    assert_eq!(eval(&mut s, "1").unwrap()[0].value(), &Value::Int32(1));
    set(&mut s, growth + 128);
    drop(eval(&mut s, source).unwrap());
    assert_eq!(s.heap_bytes(), growth);
    assert_eq!(s.frame().cached_culture_growth("fr-FR"), 0);
    s.frame().clear_culture_cache();
    assert_eq!(s.heap_bytes(), 0);
}

#[test]
fn retained_objects_and_streamed_scalars_share_one_budget_across_runs() {
    let mut s = Session::default();
    let object = eval(&mut s, "$a=@{};$a.self=$a; $a").unwrap();
    let before = s.heap_bytes();
    set(&mut s, before + 2 * size_of::<usize>() + 6);
    let mut saved = vec![];
    let result = run(&mut s, "'abc';'def'", |record| {
        saved.push(record);
        Continue(())
    });
    rejected(result, before + 2 * size_of::<usize>() + 6);
    assert_eq!(saved.len(), 1);
    assert_eq!(s.heap_bytes(), before + 2 * size_of::<usize>() + 6);
    drop(saved);
    drop(object);
    assert_eq!(eval(&mut s, "'abc'").unwrap().len(), 1);
    assert_eq!(s.heap_bytes(), 0);
}

#[test]
fn consumed_temporaries_release_their_charge_before_the_next_operand() {
    let source = "('x'*1000).Length -eq '1000'";
    let mut session = Session::default();
    let peak = 4 * size_of::<usize>() + 2002;
    set(&mut session, peak);
    assert_eq!(
        eval(&mut session, source).unwrap()[0].value(),
        &Value::Boolean(true)
    );
    set(&mut session, peak - 1);
    rejected(eval(&mut session, source), peak - 1);
}

#[test]
fn replacing_a_referenced_variable_releases_the_old_payload() {
    for write in ["$x", "$r.Value"] {
        let mut session = Session::default();
        set(&mut session, 4096);
        let source = format!(
            "$x='a'*1000; $r=[ref]$x; {write}=$null; {write}='b'*1000; $x.Length; $r.Value.Length"
        );
        let records = eval(&mut session, &source).unwrap();
        assert_eq!(records.len(), 2);
        for record in records {
            assert_eq!(record.value(), &Value::Int32(1000));
        }
        assert_eq!(session.heap_bytes(), 0);
    }
}

#[test]
fn simultaneous_index_and_rhs_are_checked_before_mutating_a_retained_dictionary() {
    let mut session = Session::default();
    set(&mut session, 1900);
    let mut output = None;
    let result = run(&mut session, "$d=@{}; $d; $d['a'*500]='b'*500", |record| {
        output = Some(record);
        Continue(())
    });
    rejected(result, 1900);
    let retained = output.unwrap();
    let Value::Object(h) = *retained.value() else {
        panic!()
    };
    let pwsh_runtime::Object::Dictionary(d) = session.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(d.entries().len(), 0);
    assert!(session.heap_bytes() < 1900);
}

#[test]
fn rejected_boxed_entry_copy_leaves_session_alias_unchanged() {
    let mut session = Session::default();
    let roots = eval(
        &mut session,
        "$x=0; $r=[ref]$x; $r.set_Value; $r; @{a=1}.GetEnumerator()",
    )
    .unwrap();
    let [setter, alias, entry] = roots.as_slice() else {
        panic!("{roots:?}")
    };
    let Value::Object(h) = *alias.value() else {
        panic!()
    };
    let before = session.heap_bytes();
    let extra = session.frame().reference_write_growth(h, entry.value());
    assert!(extra > 0);
    set(&mut session, before + extra - 1);
    rejected(
        invoke_bound(&mut session, setter, std::slice::from_ref(entry.value())),
        before + extra - 1,
    );
    assert_eq!(session.heap_bytes(), before);
    assert_eq!(
        session.frame().reference_value(h).unwrap(),
        &Value::Int32(0)
    );
    set(&mut session, before + extra);
    assert!(
        invoke_bound(&mut session, setter, std::slice::from_ref(entry.value()))
            .unwrap()
            .is_none()
    );
    assert_eq!(session.heap_bytes(), before + extra);
    assert_ne!(session.frame().reference_value(h).unwrap(), entry.value());
}

#[test]
fn transferred_capture_is_charged_once() {
    let mut session = Session::default();
    set(&mut session, size_of::<Value>() * 1536 + 4096);
    let output = eval(&mut session, "$d=@{}; $d.x = if(1){1..1024}; $d.x.Count").unwrap();
    assert_eq!(output[0].value(), &Value::Int32(1024));
}

#[test]
fn big_integer_event_text_is_checked_before_delivery() {
    let mut session = Session::default();
    set(&mut session, 15000);
    let source = format!("$a=2n;{}Write-Warning $a", "$a=$a*$a;".repeat(16));
    rejected(
        execute(&mut session, &source, &[], |_, _| {
            panic!("unexpected delivery")
        }),
        15000,
    );
}

#[test]
fn converted_progress_fields_share_the_same_budget() {
    let mut session = Session::default();
    let source = format!(
        "$a=2n;{}Write-Progress -Activity $a -Status $a",
        "$a=$a*$a;".repeat(12)
    );
    set(&mut session, 4500);
    rejected(
        execute(&mut session, &source, &[], |_, _| {
            panic!("unexpected delivery")
        }),
        4500,
    );
    set(&mut session, 7000);
    let mut delivered = false;
    assert!(
        execute(&mut session, &source, &[], |_, e| {
            let pwsh_engine::Event::Progress(progress) = e else {
                panic!("{e:?}")
            };
            assert_eq!(progress.status.len(), 1234);
            assert_eq!(progress.activity.as_ref(), Some(&progress.status));
            delivered = true;
            Continue(())
        })
        .unwrap()
        .is_continue()
    );
    assert!(delivered);
}
