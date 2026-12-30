//! Local TimeZoneInfo regressions for Unix and Windows.
#![cfg(any(unix, windows))]

use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;
#[cfg(unix)]
use std::process::Command;

// Sessions share the initial host zone. Exercise each environment in a
// separate process without changing globals in concurrently running tests.
#[test]
#[cfg(unix)]
fn unix_zoneinfo_resolution() {
    let Ok(case) = std::env::var("PWSH_TEST_ZONEINFO_CASE") else {
        for (case, zone) in [
            #[cfg(target_os = "linux")]
            ("date-line", "Pacific/Kiritimati"),
            ("brussels", "Europe/Brussels"),
            ("empty-root", "Europe/Brussels"),
            ("invalid", "UTC+5"),
            ("isolated", "Pacific/Kiritimati"),
        ] {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "unix_zoneinfo_resolution"])
                .env("PWSH_TEST_ZONEINFO_CASE", case)
                .env("TZ", zone);
            if case == "empty-root" {
                cmd.env("TZDIR", "");
            }
            if case == "isolated" {
                cmd.env("TZDIR", std::env::current_exe().unwrap());
            }
            assert!(cmd.status().unwrap().success(), "{case} ({zone})");
        }
        return;
    };
    if matches!(case.as_str(), "brussels" | "empty-root") {
        brussels_transitions();
        return;
    }
    let mut session = Session::default();
    let mut times = Vec::new();
    let result = run(
        &mut session,
        r#"
        '0001-01-02T00:00:00Z'.ToDateTime($null).ToString('O')
        '1905-01-02T00:00:00Z'.ToDateTime($null).ToString('O')
        '2026-01-02T00:00:00Z'.ToDateTime($null).ToString('O')
    "#,
        |item| {
            times.push(item.value().clone());
            Continue(())
        },
    );
    assert_eq!(result.unwrap(), Continue(()));
    let expected = match case.as_str() {
        "date-line" => [
            "0001-01-02T13:31:00.0000000+13:31",
            "1905-01-01T13:20:00.0000000-10:40",
            "2026-01-02T14:00:00.0000000+14:00",
        ],
        "invalid" | "isolated" => [
            "0001-01-02T00:00:00.0000000+00:00",
            "1905-01-02T00:00:00.0000000+00:00",
            "2026-01-02T00:00:00.0000000+00:00",
        ],
        _ => panic!("Unknown zone test {case}"),
    };
    assert_eq!(times, expected.map(|s| Value::String(s.into())));
}

#[cfg(windows)]
#[test]
fn windows_local_zone_resolution() {
    // CI selects Romance Standard Time and restores the machine setting.
    // Never change a developer's clock or zone during an ordinary test.
    if std::env::var("PWSH_TEST_BRUSSELS").as_deref() == Ok("1") {
        brussels_transitions();
    }
}

fn brussels_transitions() {
    let mut session = Session::default();
    #[cfg(windows)]
    assert_eq!(session.time_zone().at_utc(0).minutes(), 60);
    let mut records = Vec::new();
    assert_eq!(
        run(
            &mut session,
            r#"
        '2026-03-29T00:59:59Z'.ToDateTime($null).ToString('O')
        '2026-03-29T01:00:00Z'.ToDateTime($null).ToString('O')
        '2026-10-25T00:59:59Z'.ToDateTime($null).ToString('O')
        '2026-10-25T01:00:00Z'.ToDateTime($null).ToString('O')
        [datetime]::new(2026,10,25,2,30,0).ToUniversalTime().ToString('O')
        [datetime]::new(2026,3,29,2,30,0).ToUniversalTime().ToString('O')
    "#,
            |item| {
                records.push(item.value().clone());
                Continue(())
            }
        )
        .unwrap(),
        Continue(())
    );
    assert_eq!(
        records,
        [
            "2026-03-29T01:59:59.0000000+01:00",
            "2026-03-29T03:00:00.0000000+02:00",
            "2026-10-25T02:59:59.0000000+02:00",
            "2026-10-25T02:00:00.0000000+01:00",
            "2026-10-25T01:30:00.0000000Z",
            "2026-03-29T01:30:00.0000000Z",
        ]
        .map(|s| Value::String(s.into()))
    );
}
