//! A failed return operand leaves the current arm and its assignments live.
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Break;
use std::ops::ControlFlow::Continue;

fn records(source: &str) -> Vec<Result<i32, String>> {
    let mut session = Session::default();
    // Collect between statements so suspended assignment targets and outputs
    // must stay rooted until the operand finishes.
    session.set_execution_limits(ExecutionLimits {
        heap_bytes: Some(64 * 1024),
        ..Default::default()
    });
    let mut records = Vec::new();
    let flow = run_with_streams(&mut session, source, |event| {
        records.push(match event {
            Ok(record) => match record.value() {
                Value::Int32(n) => Ok(*n),
                value => panic!("unexpected output {value:?}"),
            },
            Err(Error::WriteError { id, .. }) => Err(id),
            Err(error) => Err(error.stream_record().unwrap().0.to_owned()),
        });
        Continue(())
    });
    assert_eq!(flow.unwrap(), Continue(()));
    assert_eq!(session.live_objects(), 0);
    records
}

#[test]
fn failed_expression_resumes_its_arm_and_outer_assignments() {
    assert_eq!(
        records("function F { $x=if (1) {1; $y=if (1) { 2; return (1/0); 3 };4};5; $x; $y };F;6"),
        [
            Err("RuntimeException".into()),
            Ok(5),
            Ok(1),
            Ok(4),
            Ok(2),
            Ok(3),
            Ok(6)
        ]
    );
    assert_eq!(
        records("function F { 1; return (1/0); 2 }; F; 3"),
        [Ok(1), Err("RuntimeException".into()), Ok(2), Ok(3)]
    );
    assert_eq!(
        records("$ErrorActionPreference='SilentlyContinue'; $x=if (1) {1; return (1/0); 2};3;$x;4"),
        [Ok(3), Ok(1), Ok(2), Ok(4)]
    );
}

#[test]
fn rejected_command_binding_cancels_the_return() {
    assert_eq!(
        records("$x=if (1) {1; return Write-Warning hi -WarningAction BAD; 2};3;$x;4"),
        [
            Err(
                "CannotConvertArgumentNoMessage,Microsoft.PowerShell.Commands.WriteWarningCommand"
                    .into()
            ),
            Ok(3),
            Ok(1),
            Ok(2),
            Ok(4)
        ]
    );
}

#[test]
fn failed_pipeline_resumes_even_when_the_producer_is_suspended() {
    for producer in ["5,6", "F"] {
        let source = format!(
            "function F {{5;6}}; $x=if (1) {{1; return {producer} | ForEach-Object {{begin {{9}} process {{$_}}}}; 2}}; 3; $x; 4"
        );
        assert_eq!(
            records(&source),
            [
                Err("InvalidOperation,Microsoft.PowerShell.Commands.ForEachObjectCommand".into()),
                Ok(3),
                Ok(1),
                Ok(2),
                Ok(4)
            ]
        );
    }
}

#[test]
fn failed_enumeration_keeps_return_output_in_the_innermost_collector() {
    let source = r#"
        function F {
            $h = [ordered]@{A=5; B=6}
            $z = 7
            $x = if (1) {
                1
                $y = if (1) {
                    10
                    return $h.Values | ForEach-Object { $h.Add('C',7); $_ }
                    20
                }
                2
            }
            3; $x; 4; $y; $z
        }
        F
    "#;
    assert_eq!(
        records(source),
        [
            Err("BadEnumeration".into()),
            Ok(3),
            Ok(1),
            Ok(2),
            Ok(4),
            Ok(10),
            Ok(5),
            Ok(20),
            Ok(7)
        ]
    );
    // A regular assignment still discards the failed pipeline's output.
    assert_eq!(
        records(&source.replace("return $h.Values", "$z = $h.Values")),
        [
            Err("BadEnumeration".into()),
            Ok(3),
            Ok(1),
            Ok(2),
            Ok(4),
            Ok(10),
            Ok(20),
            Ok(7)
        ]
    );
}

#[test]
fn successful_return_finishes_the_operand_before_releasing_captures() {
    assert_eq!(records("$x=if (1) {1; return; 2}; 3; $x; 4"), [Ok(1)]);
    assert_eq!(
        records(
            "function F {5;1/0;6}; $x=if (1) {1; return F | ForEach-Object { $_ * 10 }; 2}; 3; $x; 4"
        ),
        [Err("RuntimeException".into()), Ok(1), Ok(50), Ok(60)]
    );
    assert_eq!(
        records(
            "function F { $x=if (1) { @{n=1}; return 2,3 | ForEach-Object { @{n=$_} }; 4 }; 5 }; F | ForEach-Object { $_.n }"
        ),
        [Ok(1), Ok(2), Ok(3)]
    );
}

#[test]
fn uncaptured_return_keeps_ranges_lazy() {
    let mut session = Session::default();
    session.set_execution_limits(ExecutionLimits {
        collection_items: Some(1),
        steps: Some(50),
        ..Default::default()
    });
    let flow = run_with_streams(
        &mut session,
        "function F { if (1) { return 1..1000000 } }; F",
        |record| {
            assert_eq!(*record.unwrap().value(), Value::Int32(1));
            Break(())
        },
    );
    assert_eq!(flow.unwrap(), Break(()));
}
