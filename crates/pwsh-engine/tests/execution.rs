//! Offline execution contract. Native results are checked without a subprocess or CLR.
use serde::Deserialize;

use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::LazyLock;

#[path = "../../../tests/powershell-oracle/compare.rs"]
mod projection;

const ORACLE: &str = include_str!("../../../tests/execution/oracle.json");
const MATRIX: &str = include_str!("../../../tests/execution/matrix.json");

mod support;
use support::Execution;
use support::Record;
use support::Termination;
use support::Typed;
use support::decode;
use support::validate;
static SNAPSHOT: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(ORACLE).unwrap());

// Future native cases supply their own projected results here.
fn compare(case: &str, actual: &Value) -> Result<(), String> {
    let expected = SNAPSHOT["cases"]
        .get(case)
        .ok_or_else(|| format!("{case}: unknown case"))?;
    projection::compare(case, &expected["result"], actual)
}

#[test]
fn snapshots_match_reviewed_sources_and_schema() {
    validate(&SNAPSHOT).unwrap();
}

#[test]
fn reject_stale_provenance_and_unknown_capture_types() {
    let mut stale = SNAPSHOT.clone();
    stale["provenance"]["Capture.cs"] = "old".into();
    assert!(validate(&stale).unwrap_err().contains("provenance"));
    let mut bad = SNAPSHOT.clone();
    bad["cases"]["containers"]["result"]["records"][0]["value"]["type"] = "Dictionary`2".into();
    assert!(validate(&bad).unwrap_err().contains("containers"));
}

#[test]
fn reject_invalid_recordings() {
    for (kind, text) in [
        ("UInt16", "70000"),
        ("Int32", "banana"),
        ("Byte", "-1"),
        ("Decimal", "79228162514264337593543950336"),
        ("Decimal", "0.00000000000000000000000000001"),
        ("Single", "1e40"),
        ("Double", "1e400"),
    ] {
        let mut result = SNAPSHOT["cases"]["containers"]["result"].clone();
        result["records"][0]["value"]["entries"][2]["value"]["items"][0] =
            json!({"type":kind,"value":text});
        assert!(decode(&result).is_err(), "{kind} {text}");
    }
    let mut result = SNAPSHOT["cases"]["empty"]["result"].clone();
    result["termination"]["status"] = 7.into();
    assert!(decode(&result).is_err());
}

#[test]
fn array_declarations_constrain_items_even_in_nested_arrays() {
    let mut result = SNAPSHOT["cases"]["containers"]["result"].clone();
    assert_eq!(result["records"][3]["value"]["element"], "Int32[]");
    assert!(decode(&result).is_ok());
    for name in ["String[]", "Int32[,]", "Int32", "banana[]"] {
        result["records"][3]["value"]["element"] = name.into();
        assert!(decode(&result).is_err(), "{name}");
    }

    let mut result = SNAPSHOT["cases"]["array"]["result"].clone();
    let mut accepts = |name: &str, items: Vec<Value>| {
        result["records"][0]["value"] = json!({
            "type":"Array", "element":name, "lengths":[items.len()],
            "lowerBounds":[0], "items":items
        });
        decode(&result).is_ok()
    };
    let nested = |element: &str| {
        json!({
            "type":"Array","element":element,"lengths":[0],"lowerBounds":[0],"items":[]
        })
    };
    assert!(accepts("Object[]", vec![nested("String")]));
    let mut shifted = nested("Int32");
    shifted["lowerBounds"] = json!([100]);
    assert!(!accepts("Int32[]", vec![shifted.clone()]));
    assert!(accepts("Object", vec![shifted]));
    assert!(!accepts("Object[]", vec![nested("Int32")]));
    assert!(!accepts("Object[]", vec![nested("banana[]")]));
    let string = json!({"type":"String","value":"x"});
    assert!(!accepts("Int32", vec![string.clone()]));
    assert!(!accepts("Int32", vec![json!({"type":"Null"})]));
    assert!(accepts("Object", vec![string, json!({"type":"Null"})]));
    assert!(accepts("Int32[]", vec![]));
    for name in ["banana", "banana[]", "banana[,][]", "Int32[foo]", ""] {
        assert!(!accepts(name, vec![]), "{name}");
    }
}

#[test]
fn hashtable_keys_follow_clr_ordinal_order() {
    let mut result = SNAPSHOT["cases"]["containers"]["result"].clone();
    // The surrogate pair for U+10000 sorts before U+E000 in UTF-16.
    result["records"][1]["value"]["entries"][0]["key"] = "\u{10000}".into();
    result["records"][1]["value"]["entries"][1]["key"] = "\u{e000}".into();
    assert!(decode(&result).is_ok());
    result["records"][1]["value"]["entries"]
        .as_array_mut()
        .unwrap()
        .reverse();
    assert!(decode(&result).is_err());
    result["records"][1]["value"]["type"] = "OrderedDictionary".into();
    assert!(decode(&result).is_ok());
}

#[test]
fn numeric_widths_and_array_shapes() {
    let cases = &SNAPSHOT["cases"];
    let scalars = cases["scalars"]["result"]["records"].as_array().unwrap();
    for (record, kind) in scalars.iter().rev().zip(["Double", "Single", "Decimal"]) {
        assert_eq!(record["value"], json!({"type":kind,"value":"1.25"}));
    }
    let mut result = cases["containers"]["result"].clone();
    let grid = &mut result["records"][2]["value"];
    assert_eq!(grid["lengths"], json!([2, 3]));
    assert_eq!(grid["lowerBounds"], json!([0, 0]));
    assert_eq!(grid["items"][3], json!({"type":"Int32","value":"7"}));
    grid["lengths"] = json!([3, 2]);
    assert!(compare("containers", &result).is_err());
    result["records"][2]["value"]["lengths"] = json!([2, 2]);
    assert!(decode(&result).is_err());
}

#[test]
fn pipeline_contracts() {
    for (name, values) in [
        ("function-output", &[2, 4, 6][..]),
        ("range", &[2, 4, 6, 8, 10]),
    ] {
        let records = values
            .iter()
            .map(|n| json!({"stream":"success","value":{"type":"Int32","value":n.to_string()}}))
            .collect::<Vec<_>>();
        compare(
            name,
            &json!({"records":records, "termination":{"kind":"completed","status":0}}),
        )
        .unwrap();
    }
    let fixtures = &SNAPSHOT["cases"];
    assert_eq!(fixtures["empty"]["result"]["records"], json!([]));
    assert_eq!(
        fixtures["null"]["result"]["records"],
        json!([{"stream":"success","value":{"type":"Null"}}])
    );
    assert_eq!(
        fixtures["array"]["result"]["records"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        fixtures["array"]["result"]["records"][0]["value"]["type"],
        "Array"
    );
    assert_eq!(
        fixtures["enumerated"]["result"]["records"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn host_contracts() {
    let cases = &SNAPSHOT["cases"];
    let stream = &cases["streams"]["result"];
    let channels = stream["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["stream"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        channels,
        [
            "success",
            "warning",
            "success",
            "verbose",
            "debug",
            "information",
            "error",
            "success"
        ]
    );
    assert_eq!(
        stream["termination"],
        json!({"kind":"completed","status":0})
    );
    assert_eq!(stream["records"][6]["id"], "FixtureError");
    assert_eq!(stream["records"][6]["message"], "recoverable");
    assert_eq!(cases["error"]["result"]["records"][0]["id"], "FixtureError");
    for name in [
        "warning",
        "verbose",
        "debug",
        "information",
        "error",
        "progress",
    ] {
        let records = cases[name]["result"]["records"].as_array().unwrap();
        assert_eq!(records.len(), 1, "{name}");
        assert_eq!(records[0]["stream"], name);
    }
    let progress = &cases["progress-order"]["result"]["records"];
    assert_eq!(
        *progress,
        json!([
            {"stream":"progress","activity":"Copy","activityId":4,"parentId":-1,"kind":"Processing","status":"Working","percent":50,"currentOperation":"files","secondsRemaining":3},
            {"stream":"success","value":{"type":"Int32","value":"1"}},
            {"stream":"progress","activity":"Child","activityId":5,"parentId":4,"kind":"Processing","status":"Working","percent":75,"currentOperation":null,"secondsRemaining":-1},
            {"stream":"warning","message":"hello"},
            {"stream":"progress","activity":"Child","activityId":5,"parentId":4,"kind":"Completed","status":"Processing","percent":-1,"currentOperation":null,"secondsRemaining":-1},
            {"stream":"success","value":{"type":"Int32","value":"2"}},
            {"stream":"progress","activity":"Copy","activityId":4,"parentId":-1,"kind":"Completed","status":"Processing","percent":-1,"currentOperation":null,"secondsRemaining":-1}
        ])
    );
    let input = &cases["pipeline-input"];
    let values = input["result"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["value"]["value"])
        .collect::<Vec<_>>();
    assert_eq!(json!(values), input["input"]);
    for (name, termination) in [
        ("throw", json!({"kind":"throw","status":1,"id":"stop"})),
        ("exit", json!({"kind":"exit","status":7})),
    ] {
        compare(
            name,
            &json!({
                "records":[{"stream":"success","value":{"type":"Int32","value":"1"}}],
                "termination":termination
            }),
        )
        .unwrap();
    }
}

#[test]
fn first_difference_includes_case_record_and_field() {
    let cases = &SNAPSHOT["cases"];
    let check = |case: &str, field: &str, change: fn(&mut Value)| {
        let mut actual = cases[case]["result"].clone();
        change(&mut actual);
        let error = compare(case, &actual).unwrap_err();
        assert!(error.starts_with(&format!("{case}.{field}:")), "{error}");
    };
    check("scalars", "records[0].value.type", |r| {
        r["records"][0]["value"]["type"] = "Int64".into()
    });
    // Both records print as 1, but their widths and order matter.
    check("scalars", "records[0].value.type", |r| {
        r["records"].as_array_mut().unwrap().swap(0, 1)
    });
    check("range", "records[0].value.value", |r| {
        r["records"].as_array_mut().unwrap().swap(0, 1)
    });
    check("streams", "records[1].stream", |r| {
        r["records"][1]["stream"] = "verbose".into()
    });
    check("streams", "records[6].message", |r| {
        r["records"][6]["message"] = "changed".into()
    });
    check("progress-order", "records[0].currentOperation", |r| {
        r["records"][0]["currentOperation"] = "folders".into()
    });
    check("progress-order", "records[0].secondsRemaining", |r| {
        r["records"][0]["secondsRemaining"] = 20.into()
    });
    check("progress-order", "records[4].kind", |r| {
        r["records"][4]["kind"] = "Processing".into()
    });
    check("progress-order", "records[2].parentId", |r| {
        r["records"][2]["parentId"] = 0.into()
    });
    check("streams", "records[6].id", |r| {
        r["records"][6]["id"] = "Other".into()
    });
    check("containers", "records[0].value.entries[0].key", |r| {
        r["records"][0]["value"]["entries"][0]["key"] = "other".into()
    });
    check("throw", "termination.kind", |r| {
        r["termination"]["kind"] = "completed".into()
    });
    check("exit", "termination.status", |r| {
        r["termination"]["status"] = 0.into()
    });
    assert!(compare("empty", &cases["null"]["result"]).is_err());
    assert!(compare("array", &cases["enumerated"]["result"]).is_err());
}

#[derive(Deserialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Support {
    Supported,
    Partial,
    Unsupported,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feature {
    status: Support,
    cases: Vec<String>,
    #[serde(default)]
    matched: Vec<String>,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Match,
    Mismatch(String),
    Unimplemented,
}

fn assess(case: &str, actual: Option<Value>) -> Outcome {
    let Some(actual) = actual else {
        return Outcome::Unimplemented;
    };
    match compare(case, &actual) {
        Ok(()) => Outcome::Match,
        Err(difference) => Outcome::Mismatch(difference),
    }
}

fn classify<'a>(outcomes: impl IntoIterator<Item = &'a Outcome>) -> (Support, Vec<&'a str>) {
    let mut matched = 0;
    let mut total = 0;
    let mut diagnostics = Vec::new();
    for outcome in outcomes {
        total += 1;
        match outcome {
            Outcome::Match => matched += 1,
            Outcome::Mismatch(reason) => diagnostics.push(reason.as_str()),
            Outcome::Unimplemented => {}
        }
    }
    let status = match matched {
        0 => Support::Unsupported,
        n if n == total => Support::Supported,
        _ => Support::Partial,
    };
    (status, diagnostics)
}

#[test]
fn coverage_counts_only_matching_cases() {
    let correct = assess("null", Some(SNAPSHOT["cases"]["null"]["result"].clone()));
    let mut wrong = SNAPSHOT["cases"]["exit"]["result"].clone();
    wrong["termination"]["status"] = 0.into();
    let mismatch = assess("exit", Some(wrong));
    let missing = assess("streams", None);
    let (status, reasons) = classify([&correct, &mismatch, &missing]);
    assert_eq!(status, Support::Partial);
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].starts_with("exit.termination.status:"));
    assert_eq!(classify([&mismatch, &missing]).0, Support::Unsupported);
    assert_eq!(classify([&correct]).0, Support::Supported);
}

#[test]
fn matrix_requires_native_evidence() {
    let matrix: BTreeMap<String, BTreeMap<String, Feature>> = serde_json::from_str(MATRIX).unwrap();
    assert_eq!(
        matrix.keys().map(String::as_str).collect::<Vec<_>>(),
        ["builtins", "host", "language"]
    );
    let fixtures = SNAPSHOT["cases"].as_object().unwrap();
    let native: BTreeMap<_, _> = fixtures
        .iter()
        .map(|(case, fixture)| {
            let outcome = if fixture["input"] != json!([]) {
                Outcome::Unimplemented
            } else {
                match native_result(fixture["source"].as_str().unwrap()) {
                    Ok(actual) => assess(case, actual),
                    Err(message) => Outcome::Mismatch(format!("{case}: {message}")),
                }
            };
            (case.as_str(), outcome)
        })
        .collect();
    let mut covered = BTreeSet::new();
    let mut regressions = Vec::new();
    for (category, rows) in matrix {
        assert!(!rows.is_empty());
        for (name, feature) in rows {
            let ids: BTreeSet<_> = feature.cases.iter().map(String::as_str).collect();
            assert!(
                !ids.is_empty() && ids.len() == feature.cases.len(),
                "{category}.{name}"
            );
            let (status, reasons) = classify(ids.iter().map(|id| {
                native
                    .get(id)
                    .unwrap_or_else(|| panic!("{category}.{name}: unknown {id}"))
            }));
            for reason in &reasons {
                eprintln!("{category}.{name}: {reason}");
            }
            // Pin which cases justify partial support so one regression cannot
            // hide behind a different case starting to pass.
            let matches: Vec<_> = ids
                .iter()
                .copied()
                .filter(|id| native[id] == Outcome::Match)
                .collect();
            if status != feature.status
                || (status == Support::Partial && matches != feature.matched)
            {
                regressions.push(format!("{category}.{name}: expected {:?}, got {status:?}, matched {matches:?}, differences {reasons:?}",feature.status));
            }
            covered.extend(feature.cases);
        }
    }
    assert_eq!(covered, fixtures.keys().cloned().collect());
    assert!(regressions.is_empty(), "{}", regressions.join("\n"));
}

fn native_result(source: &str) -> Result<Option<Value>, String> {
    use pwsh_engine::Error;
    use pwsh_runtime::Value as RuntimeValue;
    use std::ops::ControlFlow;
    let mut session = pwsh_runtime::Session::default();
    let mut records = Vec::new();
    let mut failure = None;
    let result = pwsh_engine::run_with_streams(&mut session, source, |event| {
        let record = match event {
            Ok(record) => record,
            Err(error) => {
                if let Some((id, message)) = error.stream_record() {
                    records.push(Record::Error {
                        id: id.into(),
                        message,
                    });
                    return ControlFlow::Continue(());
                }
                failure = Some(format!("unexpected stream error {error:?}"));
                return ControlFlow::Break(());
            }
        };
        let value = match record.value() {
            RuntimeValue::Int32(n) => Typed::Int32 {
                value: n.to_string(),
            },
            RuntimeValue::Null => Typed::Null {},
            RuntimeValue::String(s) => Typed::String {
                value: s.to_string(),
            },
            RuntimeValue::Boolean(b) => Typed::Boolean { value: *b },
            other => {
                failure = Some(format!("unexpected output {other:?}"));
                return ControlFlow::Break(());
            }
        };
        records.push(Record::Success { value });
        ControlFlow::Continue(())
    });
    if let Some(message) = failure {
        return Err(message);
    }
    let termination = match result {
        Ok(ControlFlow::Continue(())) => Termination::Completed { status: 0 },
        Err(Error::Unsupported(_)) => return Ok(None),
        Err(Error::Throw { value, .. }) => {
            let RuntimeValue::String(message) = value.value() else {
                return Err("expected string throw".into());
            };
            Termination::Throw {
                status: 1,
                id: message.to_string(),
            }
        }
        other => return Err(format!("unexpected termination {other:?}")),
    };
    assert_eq!(session.live_objects(), 0);
    Ok(Some(json!(Execution {
        records,
        termination
    })))
}
