use pwsh_engine::Event;
use pwsh_engine::execute;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Break;
use std::ops::ControlFlow::Continue;

fn outputs(source: &str, input: &[&str]) -> Vec<Value> {
    let mut result = Vec::new();
    let mut session = Session::default();
    let input = input.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        execute(&mut session, source, &input, |_, e| {
            let Event::Success(v) = e else {
                panic!("{e:?}")
            };
            result.push(v.value().clone());
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(session.live_objects(), 0);
    result
}

#[test]
fn pipeline_assignment_suspends_and_roots_the_original_receiver() {
    let source = "function Emit { 1..130 | ForEach-Object { @{x=$_} } }; $a=@{}; $a.list=Emit; $a.list.Count; $a.list[0].x; $a.list[-1].x";
    assert_eq!(outputs(source, &[]), [130, 1, 130].map(Value::Int32));
    assert_eq!(
        outputs("$a=3..1 | % { $_ * 4 } | % { $_ + 1 }; $a", &[]),
        [13, 9, 5].map(Value::Int32)
    );
}

#[test]
fn pipeline_items_are_live_and_automatic_variables_are_local() {
    assert_eq!(
        outputs("$a=1,2; $a | % { $a[1]=7; $_ }", &[]),
        [1, 7].map(Value::Int32)
    );
    assert_eq!(
        outputs("1..2 | % { $_=42; $_; $PSItem }; $_", &[]),
        [
            Value::Int32(42),
            Value::Int32(42),
            Value::Int32(42),
            Value::Int32(42),
            Value::Null
        ]
    );
    assert_eq!(
        outputs("1..2 | % { process { $_ } }", &[]),
        [1, 2].map(Value::Int32)
    );
}

#[test]
fn foreach_invokes_a_single_process_or_end_clause_only_when_input_arrives() {
    let mut session = Session::default();
    let mut events = Vec::new();
    let source = r#"
        $x=77
        $x=1..2 | % { $_ } | % { begin {11} process {$_} end {22} }
        $x
        1 | % { begin {11} }
        1 | % { clean {11} }
        1 | % { process {$_} end {} }
        @() | % { begin {} process {} }
        1..2 | ForEach-Object { process { $_ } } | % { end { $_ * 3 } }
    "#;
    let result = execute(&mut session, source, &[], |_, e| {
        events.push(match e {
            Event::Success(v) => Ok(v.value().clone()),
            Event::Error(e) => Err(e.stream_record().unwrap().0),
            other => panic!("{other:?}"),
        });
        Continue(())
    });
    assert_eq!(result.unwrap(), Continue(()));
    let invalid = "InvalidOperation,Microsoft.PowerShell.Commands.ForEachObjectCommand";
    assert_eq!(
        events,
        [
            Err(invalid),
            Ok(Value::Int32(77)),
            Err(invalid),
            Err(invalid),
            Err(invalid),
            Ok(Value::Int32(3)),
            Ok(Value::Int32(6))
        ]
    );
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn host_input_is_ordered_and_visible_at_end() {
    assert_eq!(
        outputs(
            "begin { 0 } process { return $_; 99 } end { $_; 88 }",
            &["a", "b"]
        ),
        [
            Value::Int32(0),
            Value::String("a".into()),
            Value::String("b".into()),
            Value::String("b".into()),
            Value::Int32(88)
        ]
    );
    assert_eq!(
        outputs("process { $_; 99 }", &[]),
        [Value::Null, Value::Int32(99)]
    );
}

#[test]
fn cancellation_stops_a_lazy_range_before_the_next_statement() {
    let mut session = Session::default();
    assert_eq!(
        execute(
            &mut session,
            "1..2000000000 | % { $x=@{}; $x.self=$x; $_; throw 'late' }",
            &[],
            |_, e| {
                let Event::Success(v) = e else { panic!() };
                assert_eq!(v.value(), &Value::Int32(1));
                Break(())
            }
        )
        .unwrap(),
        Break(())
    );
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn functions_defined_in_shared_scopes_survive() {
    assert_eq!(
        outputs(
            "begin {function Test-Tmp { 75 }} process { Test-Tmp }",
            &["a", "b"]
        ),
        [75, 75].map(Value::Int32)
    );
    assert_eq!(
        outputs("0 | % {function XyzTest { 3 }}; XyzTest", &[]),
        [Value::Int32(3)]
    );
    assert_eq!(
        outputs("$OFS='|'; [string](1,2,3)", &[]),
        [Value::String("1|2|3".into())]
    );
}

#[test]
fn named_blocks_share_the_item_but_pipeline_stages_restore_it() {
    assert_eq!(
        outputs(
            "function Test-X { begin { $_=87 } process { $_ } end { $PSItem } }; Test-X",
            &["a"]
        ),
        [Value::Null, Value::Null]
    );
    assert_eq!(
        outputs("process { $_=42 } end { $_; $PSItem }", &["a"]),
        [42, 42].map(Value::Int32)
    );
    assert_eq!(
        outputs(
            "process { $PSItem=42; 1,2 | ForEach-Object { $_=3; $PSItem }; $_ } end { $_; $PSItem }",
            &["a"]
        ),
        [3, 3, 42, 42, 42].map(Value::Int32)
    );
    assert_eq!(
        outputs("begin {$_=42; $PSItem} process {$_} end {$_}", &["a"]),
        [
            Value::Int32(42),
            Value::String("a".into()),
            Value::String("a".into())
        ]
    );
}

#[test]
fn parameter_aliases_share_a_local_cell_and_shadow_the_pipeline() {
    assert_eq!(
        outputs(
            r#"
        function F($PSItem) { $_ }
        function G($_) { $PSItem }
        function Change($pSiTeM) { $cell=[ref]$_; $cell.Value=31; $PSItem; $_=32; $cell.Value }
        F 42
        G 58
        7,8 | ForEach-Object { F 11; G 22; Change 30; $_; $PSItem }
    "#,
            &[]
        ),
        [42, 58, 11, 22, 31, 32, 7, 7, 11, 22, 31, 32, 8, 8].map(Value::Int32)
    );
}
