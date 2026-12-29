use pwsh_engine::Error;
use pwsh_engine::Event;
use pwsh_engine::Progress;
use pwsh_engine::execute;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Break;
use std::ops::ControlFlow::Continue;

fn events(source: &str) -> Vec<Event> {
    let mut records = vec![];
    let result = execute(&mut Session::default(), source, &[], |_, event| {
        records.push(event);
        Continue(())
    });
    assert_eq!(result.unwrap(), Continue(()));
    records
}

#[test]
fn progress_preserves_custom_fields_and_can_complete_by_id_alone() {
    let records = events(
        "Write-Progress Scan Done 11 -ParentId 5 -SecondsRemaining -8 -CurrentOperation files -PercentComplete 83; Write-Progress -Id 11 -Completed",
    );
    let [Event::Progress(update), Event::Progress(done)] = records.as_slice() else {
        panic!("{records:?}")
    };
    assert_eq!(
        update,
        &Progress {
            activity: Some("Scan".into()),
            activity_id: 11,
            parent_id: 5,
            completed: false,
            current_operation: Some("files".into()),
            seconds_remaining: -8,
            status: "Done".into(),
            percent: 83
        }
    );
    assert_eq!(
        done,
        &Progress {
            activity: None,
            activity_id: 11,
            parent_id: -1,
            completed: true,
            current_operation: None,
            seconds_remaining: -1,
            status: "Processing".into(),
            percent: -1
        }
    );
}

#[test]
fn progress_parameter_errors_resume_at_the_next_statement() {
    for (args, prefix) in [
        ("-Status Busy", "MissingActivity"),
        ("Scan -ParentId 0", "Argument"),
        ("Scan -Status ''", "ParameterArgumentValidationError"),
        (
            "Scan -PercentComplete 101",
            "ParameterArgumentValidationError",
        ),
        ("Scan -Id -1", "ParameterArgumentValidationError"),
        ("Scan -ParentId -2", "ParameterArgumentValidationError"),
    ] {
        let records = events(&format!("Write-Progress {args}; 34"));
        let [
            Event::Error(Error::WriteError { id, .. }),
            Event::Success(next),
        ] = records.as_slice()
        else {
            panic!("{records:?}")
        };
        assert_eq!(
            id,
            &format!("{prefix},Microsoft.PowerShell.Commands.WriteProgressCommand")
        );
        assert_eq!(next.value(), &Value::Int32(34));
    }
}

#[test]
fn information_capture_and_function_error_ids_respect_their_streams() {
    let records = events(
        "
        Write-Warning hidden -WarningAction SilentlyContinue
        Write-Progress hidden -ProgressAction Ignore
        Write-Information hidden -InformationAction Ignore
        Write-Verbose hidden -Verbose:$false
        Write-Debug hidden -Debug:$false
        Write-Information 17 -InformationAction SilentlyContinue
        function Send-Message { Write-Error changed -ErrorId InvalidData }
        send-message
    ",
    );
    let [
        Event::Information(value),
        Event::Error(Error::WriteError { id, message }),
    ] = records.as_slice()
    else {
        panic!("{records:?}")
    };
    assert_eq!(value.value(), &Value::Int32(17));
    assert_eq!(id, "InvalidData,Send-Message");
    assert_eq!(message, "changed");
}

#[test]
fn stop_preserves_stream_order_and_allows_cancellation() {
    for (source, stream) in [
        ("Write-Warning a -WarningAction Stop; 99", "Warning"),
        ("Write-Progress b -ProgressAction Stop; 99", "Progress"),
        (
            "Write-Information c -InformationAction Stop; 99",
            "Information",
        ),
    ] {
        for cancel in [true, false] {
            let mut count = 0;
            let result = execute(&mut Session::default(), source, &[], |_, event| {
                count += 1;
                assert!(matches!(
                    event,
                    Event::Warning(_) | Event::Progress(_) | Event::Information(_)
                ));
                if cancel { Break(()) } else { Continue(()) }
            });
            assert_eq!(count, 1);
            if cancel {
                assert_eq!(result.unwrap(), Break(()));
            } else {
                let Error::WriteError { id, .. } = result.unwrap_err() else {
                    panic!()
                };
                assert_eq!(
                    id,
                    format!(
                        "ActionPreferenceStop,Microsoft.PowerShell.Commands.Write{stream}Command"
                    )
                );
            }
        }
    }
    let failure = execute(
        &mut Session::default(),
        "Write-Error bad -ErrorId BadItem -ErrorAction Stop; 1",
        &[],
        |_, _| panic!(),
    )
    .unwrap_err();
    assert!(matches!(failure,Error::WriteError{id,..} if id=="BadItem"));
}
