//! Linux TimeZoneInfo probes verified with PowerShell 7.7.1.
#![cfg(target_os = "linux")]

use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;
use std::process::Command;

// Sessions share the initial host zone. Exercise each environment in a
// separate process without changing globals in concurrently running tests.
#[test]
fn linux_zoneinfo_resolution() {
    let Ok(case) = std::env::var("PWSH_TEST_ZONEINFO_CASE") else {
        for (case, zone) in [
            ("date-line", "Pacific/Kiritimati"),
            ("invalid", "UTC+5"),
            ("isolated", "Pacific/Kiritimati"),
        ] {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "linux_zoneinfo_resolution"])
                .env("PWSH_TEST_ZONEINFO_CASE", case)
                .env("TZ", zone);
            if case == "isolated" {
                cmd.env("TZDIR", std::env::current_exe().unwrap());
            }
            assert!(cmd.status().unwrap().success(), "{case} ({zone})");
        }
        return;
    };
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
