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

#[path = "../../../tests/compatibility/probes.rs"]
mod probes;
mod support;
use support::Execution;
use support::Record;
use support::Termination;
use support::Typed;
use support::decode;
use support::validate;
static SNAPSHOT: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(ORACLE).unwrap());

// Compare complete records and termination, including the first differing path.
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
    for field in [
        "powershell",
        "dotnet",
        "icu",
        "culture",
        "timeZone",
        "tzdata",
    ] {
        let mut stale = SNAPSHOT.clone();
        stale["provenance"]["environment"][field] = "old".into();
        assert!(
            validate(&stale).unwrap_err().contains("provenance"),
            "{field}"
        );
    }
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
    assert!(accepts("Int32[]", vec![nested("UInt32")]));
    assert!(accepts("UInt16[,][]", vec![nested("Int16[,]")]));
    assert!(!accepts("Int32[]", vec![nested("UInt64")]));
    assert!(!accepts("Int32[][]", vec![nested("UInt32[,]")]));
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
        ("branch", &[14]),
        ("branch-flow", &[3, 2, 1, 3]),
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

// Like the AST audit, check both sides of each reviewed difference and
// compare every other field unchanged. The matrix still counts the original
// mismatch, so intentional divergences never earn parity credit.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Difference {
    path: String,
    upstream: Value,
    native: Value,
}

#[test]
fn reviewed_execution_differences_are_exact() {
    let mut differences: BTreeMap<String, Vec<Difference>> =
        serde_json::from_str(include_str!("../../../tests/execution/differences.json")).unwrap();
    for (case, fixture) in SNAPSHOT["cases"].as_object().unwrap() {
        let input: Vec<String> = serde_json::from_value(fixture["input"].clone()).unwrap();
        let actual = native_result(fixture["source"].as_str().unwrap(), &input).unwrap();
        let Some(changes) = differences.remove(case) else {
            compare(case, &actual).unwrap();
            continue;
        };
        let mut expected = fixture["result"].clone();
        let mut paths = BTreeSet::new();
        assert!(!changes.is_empty());
        for change in changes {
            let path = change.path;
            assert!(paths.insert(path.clone()));
            let field = expected
                .pointer_mut(&path)
                .expect("existing recording field");
            assert_eq!(*field, change.upstream, "{case} {path} changed upstream");
            assert_ne!(*field, change.native);
            *field = change.native;
        }
        projection::compare(case, &expected, &actual).unwrap();
    }
    assert!(
        differences.is_empty(),
        "unknown cases: {:?}",
        differences.keys()
    );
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
            let input: Vec<String> = serde_json::from_value(fixture["input"].clone()).unwrap();
            let outcome = match native_result(fixture["source"].as_str().unwrap(), &input) {
                Ok(actual) => assess(case, Some(actual)),
                Err(message) => Outcome::Mismatch(format!("{case}: {message}")),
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
    if let Some(dir) = std::env::var_os("PWSH_REPORT_DIR") {
        probes::report(std::path::Path::new(&dir), &native);
    }
}

fn typed(
    frame: &pwsh_runtime::Frame<'_>,
    value: &pwsh_runtime::Value,
    depth: usize,
) -> Result<Typed, String> {
    use pwsh_runtime::Object;
    use pwsh_runtime::Order;
    use pwsh_runtime::Value as V;
    if depth > 64 {
        return Err("cyclic or deeply nested recording".into());
    }
    let child = |value: &V| typed(frame, value, depth + 1);
    Ok(match value {
        V::Null => Typed::Null {},
        V::String(s) => Typed::String {
            value: s.to_string(),
        },
        V::Boolean(b) => Typed::Boolean { value: *b },
        V::Byte(n) => Typed::Byte {
            value: n.to_string(),
        },
        V::SByte(n) => Typed::SByte {
            value: n.to_string(),
        },
        V::Int16(n) => Typed::Int16 {
            value: n.to_string(),
        },
        V::UInt16(n) => Typed::UInt16 {
            value: n.to_string(),
        },
        V::Int32(n) => Typed::Int32 {
            value: n.to_string(),
        },
        V::UInt32(n) => Typed::UInt32 {
            value: n.to_string(),
        },
        V::Int64(n) => Typed::Int64 {
            value: n.to_string(),
        },
        V::UInt64(n) => Typed::UInt64 {
            value: n.to_string(),
        },
        V::Single(n) => Typed::Single {
            value: pwsh_runtime::invariant_single(*n),
        },
        V::Double(n) => Typed::Double {
            value: pwsh_runtime::invariant_double(*n),
        },
        V::Decimal(n) => Typed::Decimal {
            value: n.to_string(),
        },
        V::Object(h) => match frame.inspect(*h).map_err(|e| format!("{e:?}"))? {
            Object::Array(a) => Typed::Array {
                element: a.element_type().into(),
                lengths: a.dimensions().to_vec(),
                lower_bounds: vec![0; a.dimensions().len()],
                items: a.iter().map(child).collect::<Result<_, _>>()?,
            },
            Object::Dictionary(d) => {
                let mut entries = Vec::new();
                for (k, v) in d.entries() {
                    entries.push(support::Entry {
                        key: match k {
                            V::String(key) => key.to_string(),
                            _ => return Err("recording requires string keys".into()),
                        },
                        value: child(v)?,
                    });
                }
                if d.order() == Order::Ordered {
                    Typed::OrderedDictionary { entries }
                } else {
                    entries.sort_by(|a, b| a.key.encode_utf16().cmp(b.key.encode_utf16()));
                    Typed::Hashtable { entries }
                }
            }
            other => return Err(format!("unrecordable object {other:?}")),
        },
        other => return Err(format!("unrecordable scalar {other:?}")),
    })
}

fn record(frame: &pwsh_runtime::Frame<'_>, event: pwsh_engine::Event) -> Result<Record, String> {
    use pwsh_engine::Error;
    use pwsh_engine::Event;
    Ok(match event {
        Event::Success(r) => Record::Success {
            value: typed(frame, r.value(), 0)?,
        },
        Event::Error(Error::WriteError { id, message }) => Record::Error { id, message },
        Event::Error(e) => {
            let (id, message) = e.stream_record().ok_or_else(|| format!("{e:?}"))?;
            Record::Error {
                id: id.into(),
                message,
            }
        }
        Event::Warning(message) => Record::Warning { message },
        Event::Debug(message) => Record::Debug { message },
        Event::Verbose(message) => Record::Verbose { message },
        Event::Information(r) => Record::Information {
            value: typed(frame, r.value(), 0)?,
        },
        Event::Progress(p) => Record::Progress {
            activity: p.activity,
            activity_id: p.activity_id,
            parent_id: p.parent_id,
            kind: if p.completed {
                support::ProgressKind::Completed
            } else {
                support::ProgressKind::Processing
            },
            current_operation: p.current_operation,
            seconds_remaining: p.seconds_remaining,
            status: p.status,
            percent: p.percent,
        },
    })
}

fn native_result(source: &str, input: &[String]) -> Result<Value, String> {
    let result = run_with_heap_policy(source, input, None);
    assert_eq!(
        run_with_heap_policy(source, input, Some(usize::MAX)),
        result,
        "heap accounting changed execution of {source}"
    );
    result
}

fn run_with_heap_policy(
    source: &str,
    input: &[String],
    heap_bytes: Option<usize>,
) -> Result<Value, String> {
    use pwsh_engine::Error;
    use std::ops::ControlFlow;
    let mut session = pwsh_runtime::Session::default();
    session.set_execution_limits(pwsh_engine::ExecutionLimits {
        heap_bytes,
        ..Default::default()
    });
    let mut records = Vec::new();
    let result = pwsh_engine::execute(&mut session, source, input, |frame, event| {
        // Snapshot at emission, before any subsequent mutation of the graph.
        records.push(record(frame, event));
        ControlFlow::Continue(())
    });
    let records = records.into_iter().collect::<Result<Vec<_>, _>>()?;
    let termination = match result {
        Ok(ControlFlow::Continue(())) => Termination::Completed { status: 0 },
        Err(Error::WriteError { id, .. }) => Termination::Throw { status: 1, id },
        Err(Error::Exit(status)) => Termination::Exit { status },
        Err(Error::Throw { id, value, .. }) => {
            drop(value);
            session.collect();
            Termination::Throw { status: 1, id }
        }
        other => return Err(format!("unexpected termination {other:?}")),
    };
    assert_eq!(session.live_objects(), 0);
    Ok(json!(Execution {
        records,
        termination
    }))
}

#[test]
fn emitted_objects_are_observed_before_mutation() {
    let result = native_result("$a=@{x=1}; $a; $a.x=2; $a", &[]).unwrap();
    assert_eq!(
        result["records"][0]["value"]["entries"][0]["value"]["value"],
        "1"
    );
    assert_eq!(
        result["records"][1]["value"]["entries"][0]["value"]["value"],
        "2"
    );
}

#[test]
fn throw_ids_come_from_native_values() {
    for (source, id) in [
        ("throw $null", "ScriptHalted"),
        ("throw", "ScriptHalted"),
        ("throw 12", "12"),
        ("throw $false", "False"),
        ("throw @{}", "System.Collections.Hashtable"),
        ("throw (1,2)", "1 2"),
    ] {
        assert_eq!(
            native_result(source, &[]).unwrap()["termination"],
            json!({"kind":"throw","status":1,"id":id})
        );
    }
}

#[test]
fn failed_bindings_leave_assignment_targets_untouched() {
    let result=native_result("function F($true){ 1 }; $a=31; $a=F $false; $a; $b=39; $b=Write-Progress Scan -PercentComplete 120; $b; $a=Write-Error fail; $a",&[]).unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 5);
    assert_eq!(records[1]["value"]["value"], "31");
    assert_eq!(records[3]["value"]["value"], "39");
    assert_eq!(records[4]["stream"], "error");
    let result = native_result("$a=1,2; $a.cOuNt=3; $a.Length=4; $a.x=1; 22", &[]).unwrap();
    assert_eq!(
        result["records"][0]["message"],
        "'cOuNt' is a ReadOnly property."
    );
    assert_eq!(
        result["records"][1]["message"],
        "'Length' is a ReadOnly property."
    );
    assert_eq!(result["records"][2]["id"], "PropertyAssignmentException");
    assert_eq!(result["records"][3]["value"]["value"], "22");
}

#[test]
fn rank_errors_preserve_the_exception_and_resume_execution() {
    let result = native_result(
        "$a=[int[,]]::new(1,2); [object[]]$a; [int[,]](1,2); 42",
        &[],
    )
    .unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records[0]["id"], "System.RankException");
    assert_eq!(records[1]["id"], "System.InvalidCastException");
    assert_eq!(
        records[1]["message"],
        "Unable to cast object of type 'System.Int32[]' to type 'System.Int32[,]'."
    );
    assert_eq!(records[2]["value"]["value"], "42");
}

#[test]
fn no_output_converts_at_the_binding_boundary() {
    let result=native_result("function empty {}; $a=empty; [int]$a; [bool]$a; [string]$a; [object]$a; [object[]]$a; [string]$null; $a.x=3; $a.ToString(); throw $a",&[]).unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 7);
    assert_eq!(records[0]["value"]["value"], "0");
    assert_eq!(records[1]["value"]["value"], false);
    assert_eq!(records[2]["value"]["type"], "Null");
    assert_eq!(records[3]["value"]["type"], "Null");
    assert_eq!(records[4]["value"]["value"], "");
    assert_eq!(records[5]["id"], "PropertyNotFound");
    assert_eq!(records[6]["id"], "InvokeMethodOnNull");
    assert_eq!(result["termination"]["id"], "ScriptHalted");
}

#[test]
fn rectangular_element_conversion_checks_each_input_item() {
    let result=native_result("$a=[int[,]]::new(1,1);[long[]]$a;[long[,]]$a; $a=[int[,]]::new(1,0);[long[]]$a;[long[,]]$a; [object[,]]$a; 42",&[]).unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records[0]["id"], "System.ArgumentException");
    assert_eq!(
        records[1]["message"],
        "Array was not a one-dimensional array."
    );
    assert_eq!(records[2]["id"], "System.InvalidCastException");
    assert_eq!(records[3]["id"], "System.RankException");
    assert_eq!(records[4]["value"]["value"], "42");
}

#[test]
fn ordered_indexer_errors_distinguish_bound_property_method_and_subscript() {
    let result=native_result("$d=[ordered]@{x=2}; $d.Item.Invoke(44);$d.Item.InvokeSet(2,44); $d.get_Item(44);$d.set_Item(44,23);$d[44];$d[44]=4;$d.x",&[]).unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records[0]["id"], "GetValueInvocationException");
    assert_eq!(records[1]["id"], "SetValueInvocationException");
    assert_eq!(records[2]["id"], "ArgumentOutOfRangeException");
    assert_eq!(records[3]["id"], "ArgumentOutOfRangeException");
    assert_eq!(records[4]["value"]["type"], "Null");
    assert_eq!(records[5]["id"], "System.ArgumentOutOfRangeException");
    assert_eq!(records[6]["value"]["value"], "2");
}

#[test]
fn stream_preferences_follow_scope_and_explicit_parameters_win() {
    let result =
        native_result("$ErrorActionPreference='Stop'; Write-Error 'bad'; 42", &[]).unwrap();
    assert_eq!(result["records"], json!([]));
    assert_eq!(
        result["termination"]["id"],
        "Microsoft.PowerShell.Commands.WriteErrorException"
    );
    let result=native_result("$ErrorActionPreference='Stop'; Write-Error bad -ErrorAction Continue; $WarningPreference='SilentlyContinue'; Write-Warning hidden; Write-Warning shown -WarningAction Continue; $ProgressPreference='Ignore'; Write-Progress Scan; 42",&[]).unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0]["stream"], "error");
    assert_eq!(records[1]["message"], "shown");
    assert_eq!(records[2]["value"]["value"], "42");
    let result=native_result("$VerbosePreference='Continue';function F { Write-Verbose a; $VerbosePreference='SilentlyContinue'; Write-Verbose b }; F; Write-Verbose c; Write-Verbose d -Verbose:$false; $DebugPreference='Stop'; Write-Debug e; 42",&[]).unwrap();
    assert_eq!(
        result["records"],
        json!([{"stream":"verbose","message":"a"},{"stream":"verbose","message":"c"},{"stream":"debug","message":"e"}])
    );
    assert_eq!(
        result["termination"]["id"],
        "ActionPreferenceStop,Microsoft.PowerShell.Commands.WriteDebugCommand"
    );
    let result=native_result("$ErrorActionPreference='SilentlyContinue';$true=1;$ErrorActionPreference='Stop';@{}.oops();42",&[]).unwrap();
    assert_eq!(result["records"], json!([]));
    assert_eq!(result["termination"]["id"], "MethodNotFound");
}

#[test]
fn parameter_binding_errors_use_the_callers_preference_before_common_parameters() {
    let result = native_result(
        r#"
        $before=41
        $before=Write-Progress Scan -PercentComplete 120 -ErrorAction Stop
        $before
        Write-Progress Scan -PercentComplete 120 -EA SilentlyContinue
        $ErrorActionPreference='SilentlyContinue'
        Write-Progress Scan -PercentComplete 120 -EA Stop
        $ErrorActionPreference='Stop'
        Write-Progress Scan -PercentComplete 120 -ErrorAction Continue
        42
    "#,
        &[],
    )
    .unwrap();
    let id = "ParameterArgumentValidationError,Microsoft.PowerShell.Commands.WriteProgressCommand";
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0]["id"], id);
    assert_eq!(records[1]["value"]["value"], "41");
    assert_eq!(records[2]["id"], id);
    assert_eq!(result["termination"]["id"], id);
}

#[test]
fn preference_variables_are_typed_in_the_root_scope_and_can_be_shadowed() {
    let result=native_result(r#"
        $ErrorActionPreference.GetType().FullName
        $InformationPreference.ToString()
        $WarningPreference='sil'
        $WarningPreference.ToString()
        $WarningPreference='not-a-preference'
        Write-Warning hidden
        Write-Warning shown -wa ([System.Management.Automation.ActionPreference]::Continue)
        function F {$WarningPreference='Continue'; $WarningPreference.GetType().Name; Write-Warning local}
        F
        Write-Warning hidden
        Write-Error oops -EA bad
        Write-Error oops -EA Suspend
        23
    "#,&[]).unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 10);
    assert_eq!(
        records[0]["value"]["value"],
        "System.Management.Automation.ActionPreference"
    );
    assert_eq!(records[1]["value"]["value"], "SilentlyContinue");
    assert_eq!(records[2]["value"]["value"], "SilentlyContinue");
    assert_eq!(records[3]["id"], "RuntimeException");
    assert!(
        records[3]["message"]
            .as_str()
            .unwrap()
            .contains("not-a-preference")
    );
    assert_eq!(records[4]["message"], "shown");
    assert_eq!(records[5]["value"]["value"], "String");
    assert_eq!(records[6]["message"], "local");
    assert_eq!(
        records[7]["id"],
        "CannotConvertArgumentNoMessage,Microsoft.PowerShell.Commands.WriteErrorCommand"
    );
    assert_eq!(
        records[8]["id"],
        "ParameterBindingFailed,Microsoft.PowerShell.Commands.WriteErrorCommand"
    );
    assert_eq!(records[9]["value"]["value"], "23");
}

#[test]
fn information_stop_preserves_the_object_record_before_the_error() {
    use pwsh_engine::Error;
    use pwsh_engine::Event;
    use std::ops::ControlFlow::Continue;
    let mut session = pwsh_runtime::Session::default();
    let mut records = vec![];
    let result = pwsh_engine::execute(
        &mut session,
        "$InformationPreference='Stop'; Write-Information @{a=3}; 22",
        &[],
        |_, event| {
            let Event::Information(value) = event else {
                panic!()
            };
            records.push(value);
            Continue(())
        },
    );
    let Err(Error::WriteError { id, message }) = result else {
        panic!()
    };
    assert_eq!(
        id,
        "ActionPreferenceStop,Microsoft.PowerShell.Commands.WriteInformationCommand"
    );
    assert!(message.ends_with("Stop: System.Collections.Hashtable"));
    assert_eq!(records.len(), 1);
    assert_eq!(session.live_objects(), 1);
    drop(records);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn inquire_reports_unavailable_host_after_emitting_the_warning() {
    let result = native_result("Write-Warning hi -WarningAction Inquire; 32", &[]).unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records[0]["message"], "hi");
    assert_eq!(
        records[1]["id"],
        "HostFunctionNotImplemented,Microsoft.PowerShell.Commands.WriteWarningCommand"
    );
    assert_eq!(records[2]["value"]["value"], "32");
}

#[test]
fn action_preference_cast_accepts_unique_prefixes_including_reserved_values() {
    let result = native_result(
        r#"
        ([System.Management.Automation.ActionPreference]'sil').ToString()
        ([System.Management.Automation.ActionPreference]'sus').ToString()
        [System.Management.Automation.ActionPreference]'s'
        [System.Management.Automation.ActionPreference]42
        "#,
        &[],
    )
    .unwrap();
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 4);
    assert_eq!(records[0]["value"]["value"], "SilentlyContinue");
    assert_eq!(records[1]["value"]["value"], "Suspend");
    assert_eq!(
        records[2]["id"],
        "SubstringDisambiguationEnumParseThrewAnException"
    );
    assert_eq!(records[3]["id"], "UndefinedIntegerToEnum");
}
