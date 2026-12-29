use pwsh_engine::Error;
use pwsh_engine::run;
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
