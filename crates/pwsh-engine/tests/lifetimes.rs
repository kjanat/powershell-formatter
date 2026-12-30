use pwsh_engine::Error;
use pwsh_engine::run;
use pwsh_runtime::MemberKind;
use pwsh_runtime::Object;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Break;
use std::ops::ControlFlow::Continue;

#[test]
fn return_escapes_function_and_session_frame() {
    let source = r#"
        function New-Graph {
            param($n)
            $a = @{}
            $b = @{}
            $a.child = $b
            $b.parent = $a
            $b.answer = $n
            return $a
            throw 'unreachable'
        }
        New-Graph 97
    "#;
    let mut session = Session::default();
    let mut output = Vec::new();
    assert_eq!(
        run(&mut session, source, |r| {
            output.push(r);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(session.live_objects(), 2);
    let [root] = output.as_slice() else { panic!() };
    let Value::Object(a) = *root.value() else {
        panic!()
    };
    let Object::Dictionary(map) = session.inspect(a).unwrap() else {
        panic!()
    };
    let Some(Value::Object(b)) = map.get("child") else {
        panic!()
    };
    let Object::Dictionary(child) = session.inspect(*b).unwrap() else {
        panic!()
    };
    assert_eq!(child.get("answer"), Some(&Value::Int32(97)));
    assert_eq!(child.get("parent"), Some(root.value()));
    drop(output);
    session.collect();
    assert_eq!(session.live_objects(), 0);
    assert!(session.inspect(a).is_err());
}

#[test]
fn cancelling_a_nested_call_stops_the_caller_and_sweeps_cycles() {
    let source = r#"
        function Emit($arg) {
            $arg.self = $arg
            $arg.answer = 123
            $arg.answer
            throw 'after cancellation'
        }
        $map = @{}
        Emit $map
        throw 'caller resumed'
    "#;
    let mut session = Session::default();
    for _ in 0..1000 {
        let mut count = 0;
        assert_eq!(
            run(&mut session, source, |r| {
                count += 1;
                assert_eq!(r.value(), &Value::Int32(123));
                Break(())
            })
            .unwrap(),
            Break(())
        );
        assert_eq!(count, 1);
        assert_eq!(session.live_objects(), 0);
        assert_eq!(session.slot_count(), 1);
    }
    let failure = run(&mut session, source, |_| Continue(()));
    assert!(matches!(failure, Err(Error::Throw { .. })));
    assert_eq!(session.live_objects(), 0);
    assert_eq!(
        run(&mut session, "$map", |r| {
            assert_eq!(r.value(), &Value::Null);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
}

#[test]
fn thrown_object_remains_inspectable_until_error_is_released() {
    let mut session = Session::default();
    let failure = run(&mut session, "$a=@{}; $a.self=$a; throw $a", |_| panic!()).unwrap_err();
    let Error::Throw { value, .. } = &failure else {
        panic!("{failure:?}")
    };
    let Value::Object(h) = *value.value() else {
        panic!()
    };
    assert!(session.inspect(h).is_ok());
    drop(failure);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn invalid_source_never_emits_a_prefix() {
    let mut session = Session::default();
    assert!(matches!(
        run(&mut session, "42; $x =", |_| panic!()),
        Err(Error::Parse(_))
    ));
}

#[test]
fn long_run_preserves_suspended_locals_and_host_roots() {
    let source = format!(
        r#"
        function Churn($target) {{
            {}
            $target.answer = 42
        }}
        $caller = @{{}}
        $caller.self = $caller
        $arg = @{{}}
        $escape = @{{}}
        $escape
        $escape = $null
        Churn $arg
        $caller.self.answer = $arg.answer
        $caller.answer
    "#,
        "$tmp = @{}; $tmp.self = $tmp;\n".repeat(2048)
    );
    let mut session = Session::default();
    let mut output = Vec::new();
    assert_eq!(
        run(&mut session, &source, |r| {
            output.push(r);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(output.len(), 2);
    assert_eq!(output[1].value(), &Value::Int32(42));
    let Value::Object(escaped) = *output[0].value() else {
        panic!()
    };
    assert!(session.inspect(escaped).is_ok());
    assert_eq!(session.slot_count(), 64);
    assert_eq!(session.live_objects(), 1);
    drop(output);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn unicode_bindings_share_the_same_case_rules() {
    let source = "$ä = 42; $Ä; function Ä($Ö) { $ö }; ä 73";
    let mut session = Session::default();
    let mut output = Vec::new();
    assert_eq!(
        run(&mut session, source, |r| {
            output.push(r.value().clone());
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(output, [Value::Int32(42), Value::Int32(73)]);
}

#[test]
fn read_only_parameters_fail_before_the_body() {
    let mut session = Session::default();
    for source in [
        "function F($true) { $true }; F $false",
        "function F { param($FaLsE) 1 }; F $true",
        "function F($null) { 1 }; F 4",
        "$TrUe = 0",
        "$false = 1",
    ] {
        assert!(matches!(
            run(&mut session, source, |_| panic!(
                "unexpected output for {source}"
            )),
            Err(Error::VariableNotWritable(_))
        ));
    }
}

fn outputs(source: &str) -> Vec<Value> {
    let mut session = Session::default();
    let mut values = Vec::new();
    assert_eq!(
        run(&mut session, source, |r| {
            values.push(r.value().clone());
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(session.live_objects(), 0);
    values
}

#[test]
fn chained_assignment_captures_receivers_before_rebinding() {
    assert_eq!(
        outputs("$a=@{}; $b=$a; $a.x=$a=@{}; $b.x.Count; $a.Count; $a.answer=42; $b.x.answer"),
        [Value::Int32(0), Value::Int32(0), Value::Int32(42)]
    );
}

#[test]
fn dictionary_keys_distinguish_dotless_i_and_long_s() {
    assert_eq!(
        outputs("$a=@{}; $a.I=1; $a.ı=2; $a.S=3; $a.ſ=4; $a.Count; $a.i; $a.ı; $a.s; $a.ſ"),
        [4, 1, 2, 3, 4].map(Value::Int32)
    );
}

#[test]
fn missing_members_continue_through_scalar_and_null_receivers() {
    assert_eq!(
        outputs(
            "$a=@{}; $a.missing.Count; $x=42; $x.Count; $x.missing; $x.missing.Length; 'a😀'.Length"
        ),
        [
            Value::Int32(0),
            Value::Int32(1),
            Value::Null,
            Value::Int32(0),
            Value::Int32(3)
        ]
    );
    assert!(matches!(
        run(
            &mut Session::default(),
            "$a=@{}; $a.PSBase=42; $a.PSBase",
            |_| panic!()
        ),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn assignment_errors_resume_after_inner_writes() {
    let mut session = Session::default();
    let mut events = Vec::new();
    let script =
        "$x=1; $x.TeSt=$y=42; $y; $null.TeSt=2; $TrUe=1; function F($FaLsE){ 99 }; F 1; 73";
    assert_eq!(
        pwsh_engine::run_with_streams(&mut session, script, |event| {
            events.push(
                event
                    .map(|r| r.value().clone())
                    .map_err(|e| e.stream_record().unwrap()),
            );
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    let message = "The property 'TeSt' cannot be found on this object. Verify that the property exists and can be set.";
    assert_eq!(
        events,
        [
            Err(("PropertyAssignmentException", message.into())),
            Ok(Value::Int32(42)),
            Err(("PropertyNotFound", message.into())),
            Err((
                "VariableNotWritable",
                "Cannot overwrite variable true because it is read-only or constant.".into()
            )),
            Err((
                "VariableNotWritable",
                "Cannot overwrite variable FaLsE because it is read-only or constant.".into()
            )),
            Ok(Value::Int32(73))
        ]
    );
    assert_eq!(
        pwsh_engine::run_with_streams(&mut session, "$a=@{}; $a.self=$a; $null.x=2; 73", |event| {
            assert!(matches!(event, Err(Error::PropertyNotFound(_))));
            Break(())
        })
        .unwrap(),
        Break(())
    );
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn greek_iota_subscripts_use_simple_uppercase() {
    assert_eq!(
        outputs("$ᾀ=42; $ᾈ; $a=@{}; $a.ᾀ=23; $a.ᾈ; function ᾳ($ᾐ) { $ᾘ }; ᾼ 12"),
        [42, 23, 12].map(Value::Int32)
    );
}

#[test]
fn string_members_distinguish_read_only_and_parameterized_properties() {
    let mut session = Session::default();
    let mut events = Vec::new();
    assert_eq!(
        pwsh_engine::run_with_streams(&mut session, "$x='abc'; $x.lEnGth=4; $x.Length", |event| {
            events.push(
                event
                    .map(|r| r.value().clone())
                    .map_err(|e| e.stream_record().unwrap()),
            );
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(
        events,
        [
            Err((
                "PropertyAssignmentException",
                "'lEnGth' is a ReadOnly property.".into()
            )),
            Ok(Value::Int32(3))
        ]
    );
    assert_member(
        "$x='abc'; $x.Chars",
        "Chars",
        MemberKind::ParameterizedProperty,
    );
    assert!(matches!(
        run(&mut session, "$x='abc'; $x.cHaRs=42", |_| panic!()),
        Err(Error::Unsupported(_))
    ));
}

fn assert_member(source: &str, name: &str, kind: MemberKind) {
    let mut session = Session::default();
    let mut output = Vec::new();
    assert_eq!(
        run(&mut session, source, |record| {
            output.push(record);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    let [member] = output.as_slice() else {
        panic!("{source}")
    };
    let Value::Object(h) = *member.value() else {
        panic!("{source}")
    };
    let Object::Member(m) = session.inspect(h).unwrap() else {
        panic!("{source}")
    };
    assert_eq!((m.operation.name(), m.operation.kind()), (name, kind));
}

#[test]
fn bound_members_are_distinct_from_absent_keys() {
    assert_eq!(
        outputs(
            "$a=@{}; $a.Item.Count; $a.Add.Count; $a.Keys.Count; $a.x=1; $a.y=2; $a.Values.Count; $a.Keys.Length; $x='abc'; $x.Chars.Count"
        ),
        // Keys.Length projects Length over both string keys.
        [1, 1, 0, 2, 1, 1, 1].map(Value::Int32)
    );
    assert_member("$a=@{}; $a.Item", "Item", MemberKind::ParameterizedProperty);
    assert_member("$a=@{}; $a.Add", "Add", MemberKind::Method);
    assert_eq!(
        outputs("$a=@{}; $a.Item=1; $a.Add=2; $a.item; $a.ADD; $a.missing"),
        [Value::Int32(1), Value::Int32(2), Value::Null]
    );
}

#[test]
fn scalar_method_groups_are_receiver_specific() {
    assert_eq!(
        outputs(
            "'abc'.ToUpper.Count; $n=42; $n.TryFormat.Count; $true.Equals.Length; $n.ToUpper.Count; $false.GetByteCount.Count; 'abc'.Missing.Count"
        ),
        [1, 1, 1, 0, 0, 0].map(Value::Int32)
    );
    assert_member("'abc'.ToUpper", "ToUpper", MemberKind::Method);
    assert_member("$n=42; $n.GetByteCount", "GetByteCount", MemberKind::Method);
    assert_member("$false.tostring", "ToString", MemberKind::Method);
}
