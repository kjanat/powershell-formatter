//! Replay the exact PowerShell expressions against the loaded ICU build.
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::icu_version;
use serde_json::Value as Json;
use serde_json::json;
use std::ops::ControlFlow::Continue;

const BASELINE: &str = include_str!("../../../tests/powershell-oracle/icu-baseline.json");
const COMPARISON: &str = include_str!("../../../tests/powershell-oracle/icu-comparison.json");

fn records(source: &str) -> Vec<Json> {
    let mut output = Vec::new();
    let result = pwsh_engine::run(&mut Session::default(), source, |item| {
        output.push(match item.value() {
            Value::String(s) => json!(s.as_ref()),
            Value::Boolean(b) => json!(b),
            Value::Int32(n) => json!(n),
            other => panic!("{other:?} from {source}"),
        });
        Continue(())
    });
    assert_eq!(
        result.unwrap_or_else(|e| panic!("{e:?} from {source}")),
        Continue(())
    );
    output
}

#[test]
fn compare_loaded_icu_with_powershell() {
    let baseline: Json = serde_json::from_str(BASELINE).unwrap();
    let comparison: Json = serde_json::from_str(COMPARISON).unwrap();
    let version = icu_version().map(|[major, minor, ..]| format!("{major}.{minor}"));
    let selected = match std::env::var("ORACLE_PROFILE").as_deref() {
        Ok("baseline") => Some(&baseline),
        Ok("comparison") => Some(&comparison),
        _ if version.is_none() && !cfg!(windows) => Some(&baseline),
        _ if !cfg!(target_os = "linux") => None,
        _ => [&baseline, &comparison]
            .into_iter()
            .find(|data| data["environment"]["icu"].as_str() == version.as_deref()),
    };
    if let Some(profile) = selected
        && (version.is_some() || std::env::var_os("ORACLE_PROFILE").is_some())
    {
        assert_eq!(profile["environment"]["icu"].as_str(), version.as_deref());
    }
    let mut actual = serde_json::Map::new();
    for (name, case) in baseline["cases"].as_object().unwrap() {
        assert_eq!(case["source"], comparison["cases"][name]["source"]);
        let output = records(case["source"].as_str().unwrap());
        eprintln!("ICU {version:?} {name} {output:?}");
        actual.insert(name.clone(), Json::Array(output));
    }
    if let Some(expected) = selected {
        for (name, case) in expected["cases"].as_object().unwrap() {
            assert_eq!(actual[name], case["output"], "{name} ICU {version:?}");
        }
    }
    // Also exercise these invariants on other host ICU releases.
    assert_eq!(actual["literal"], actual["ordered"]);
    assert_eq!(actual["constructor"], json!([2, 1, 2]));
    let distinct = actual["literal"][0] == 2;
    assert_eq!(
        actual["literal"],
        if distinct {
            json!([2, 1, 2])
        } else {
            json!([1, 2, 2])
        }
    );
    assert_eq!(
        actual["indexed"],
        if distinct {
            json!([10, 1, 2, true])
        } else {
            json!([9, 2, 2, false])
        }
    );
}

#[test]
#[cfg(target_os = "linux")]
fn linux_host_preferences() {
    if std::env::var_os("PWSH_TEST_BRUSSELS").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "linux_host_preferences"])
            .env("PWSH_TEST_BRUSSELS", "1")
            .env("TZ", "Europe/Brussels")
            .env("LC_ALL", "tr_TR.UTF-8")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let session = Session::default();
    assert_eq!(session.culture(), "tr-TR");
    assert_eq!(records("'i'.ToUpper()"), [json!("İ")]);
    let zone = session.time_zone();
    assert_eq!(zone.at_utc(0).minutes(), 18);
    assert_eq!(
        records(
            r#"
        '0001-01-01T00:00:00+00:01'.ToDateTime($null).ToString('O')
        '2026-07-01T00:00:00Z'.ToDateTime($null).ToString('O')
        '2026-01-01T00:00:00Z'.ToDateTime($null).ToString('O')
    "#
        ),
        [
            json!("0001-01-01T00:17:00.0000000+00:18"),
            json!("2026-07-01T02:00:00.0000000+02:00"),
            json!("2026-01-01T01:00:00.0000000+01:00")
        ]
    );
}

#[test]
#[cfg(target_os = "linux")]
fn linux_locale_names() {
    if let Ok(expected) = std::env::var("PWSH_TEST_LOCALE") {
        let mut session = Session::default();
        assert_eq!(session.culture(), expected);
        session.set_culture("nl-be");
        assert_eq!(session.culture(), "nl-BE");
        return;
    }
    for (locale, expected) in [
        (None, ""),
        (Some("C.UTF-8"), ""),
        (Some("nl_be.UTF-8"), "nl-BE"),
        (Some("zh_hans_cn.UTF-8"), "zh-Hans-CN"),
        (Some("sr_RS@latin"), "sr-RS-LATIN"),
        (Some("de_DE.UTF-8@collation=phonebook"), "de-DE"),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "linux_locale_names"])
            .env("PWSH_TEST_LOCALE", expected)
            .env_remove("LC_ALL")
            .env_remove("LC_MESSAGES")
            .env_remove("LANG");
        if let Some(locale) = locale {
            command.env("LANG", locale);
        }
        assert!(command.status().unwrap().success(), "{locale:?}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn locale_tailoring_survives_index_promotion() {
    if icu_version().is_none() {
        return;
    }
    let source = r#"
        $cmp = [StringComparer]::Create([cultureinfo]'ja-JP',$false)
        $map = [hashtable]::new($cmp)
        $map['Ａ'] = 1
        $map[1] = 1; $map[2] = 2; $map[3] = 3; $map[4] = 4
        $map[5] = 5; $map[6] = 6; $map[7] = 7; $map[8] = 8
        $map['A'] = 2
        $map.Count
        $map['Ａ']
        $map['A']
        $cmp.Equals('か','カ')
        $width = [StringComparer]::Create([cultureinfo]'en-US',[Globalization.CompareOptions]::IgnoreWidth)
        $width.Equals('ﬀ','ff')
        $width.Equals('ａ','a')
        $width.Equals('か','カ')
        $kana = [StringComparer]::Create([cultureinfo]'en-US',[Globalization.CompareOptions]::IgnoreKanaType)
        $kana.Equals('ﬀ','ff')
        $kana.Equals('ａ','a')
        $kana.Equals('か','カ')
    "#;
    assert_eq!(
        Json::Array(records(source)),
        json!([9, 2, 2, true, false, true, false, false, false, true])
    );
}

/// The host runner evaluates exactly this script with pwsh on the same machine.
/// Deliberately keep CI's ephemeral host output separate from Debian snapshots.
#[test]
#[ignore = "run tests/powershell-oracle/check-host.ps1"]
fn compare_host_powershell() {
    let expected: Json =
        serde_json::from_str(&std::env::var("PWSH_HOST_RESULTS").unwrap()).unwrap();
    let actual = records(include_str!(
        "../../../tests/powershell-oracle/host-cases.ps1"
    ));
    let nls = std::env::var("PWSH_HOST_BACKEND").unwrap() == "NLS";
    eprintln!(
        "Loaded ICU {:?}, PowerShell host output {expected}",
        icu_version()
    );
    assert_eq!(
        icu_version().is_none(),
        nls,
        "unexpected globalization backend"
    );
    assert!(
        pwsh_runtime::Collator::new("tr-TR", true)
            .unwrap()
            .is_native()
    );
    assert_eq!(Json::Array(actual), expected);
    let mut errors = Vec::new();
    let result = pwsh_engine::run_with_streams(
        &mut Session::default(),
        "'9999-12-31T23:59:59-00:01'.ToDateTime($null).ToString('O')",
        |item| {
            errors.push(item.err().unwrap().stream_record().unwrap().0);
            Continue(())
        },
    );
    assert_eq!(result.unwrap(), Continue(()));
    assert_eq!(errors, ["FormatException"]);
}
