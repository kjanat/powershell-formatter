//! Offline execution contract. No subprocess, parser or CLR dependency.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

#[path = "../../../tests/powershell-oracle/compare.rs"]
mod projection;

const PIN: &str = include_str!("../../../tests/powershell-oracle/fixtures/VERSION");
const MANIFEST: &str = include_str!("../../../tests/execution/manifest.json");
const ORACLE: &str = include_str!("../../../tests/execution/oracle.json");
const MATRIX: &str = include_str!("../../../tests/execution/matrix.json");

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Execution {
    records: Vec<Record>,
    termination: Termination,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Termination {
    Completed { status: i32 },
    Throw { status: i32, id: String },
    Exit { status: i32 },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "stream", rename_all = "lowercase", deny_unknown_fields)]
enum Record {
    Success {
        value: Typed,
    },
    Error {
        id: String,
    },
    Warning {
        message: String,
    },
    Verbose {
        message: String,
    },
    Debug {
        message: String,
    },
    Information {
        value: Typed,
    },
    Progress {
        activity: String,
        status: String,
        percent: i32,
    },
}

// Invariant numeric strings preserve precision across JSON implementations.
#[derive(Deserialize, Serialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Typed {
    Null {},
    String { value: String },
    Boolean { value: bool },
    Byte { value: String },
    SByte { value: String },
    Int16 { value: String },
    UInt16 { value: String },
    Int32 { value: String },
    UInt32 { value: String },
    Int64 { value: String },
    UInt64 { value: String },
    Decimal { value: String },
    Array { element: String, items: Vec<Typed> },
    Hashtable { entries: Vec<Entry> },
    OrderedDictionary { entries: Vec<Entry> },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: String,
    value: Typed,
}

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
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    assert_eq!(SNAPSHOT["version"], PIN.trim());
    assert_eq!(SNAPSHOT["culture"], manifest["culture"]);
    assert_eq!(manifest["culture"], "en-US");
    assert!((1..=60000).contains(&manifest["timeoutMs"].as_u64().unwrap()));
    let cases = manifest["cases"].as_object().unwrap();
    let fixtures = SNAPSHOT["cases"].as_object().unwrap();
    assert_eq!(cases.len(), fixtures.len());
    for (name, example) in cases {
        let fixture = &fixtures[name];
        assert!(!example["source"].as_str().unwrap().is_empty());
        assert!(
            example["input"]
                .as_array()
                .unwrap()
                .iter()
                .all(Value::is_string)
        );
        for key in ["source", "input"] {
            assert_eq!(example[key], fixture[key], "{name}.{key}");
        }
        let typed: Execution = serde_json::from_value(fixture["result"].clone())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        compare(name, &json!(typed)).unwrap();
    }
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
    assert_eq!(
        cases["progress"]["result"]["records"][0]["stream"],
        "progress"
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
}

fn support(passed: usize, total: usize) -> Support {
    match passed {
        0 => Support::Unsupported,
        n if n == total => Support::Supported,
        _ => Support::Partial,
    }
}

#[test]
fn coverage_counts_only_matching_cases() {
    assert_eq!(support(0, 2), Support::Unsupported);
    assert_eq!(support(1, 2), Support::Partial);
    assert_eq!(support(2, 2), Support::Supported);
}

#[test]
fn matrix_requires_native_evidence() {
    let matrix: BTreeMap<String, BTreeMap<String, Feature>> = serde_json::from_str(MATRIX).unwrap();
    assert_eq!(
        matrix.keys().map(String::as_str).collect::<Vec<_>>(),
        ["builtins", "host", "language"]
    );
    let fixtures = SNAPSHOT["cases"].as_object().unwrap();
    let mut covered = BTreeSet::new();
    // Reference recordings alone never establish native runtime support.
    let native: BTreeMap<String, Value> = BTreeMap::new();
    for (case, actual) in &native {
        compare(case, actual).unwrap();
    }
    for (category, rows) in matrix {
        assert!(!rows.is_empty());
        for (name, feature) in rows {
            let ids: BTreeSet<_> = feature.cases.iter().collect();
            assert!(
                !ids.is_empty() && ids.len() == feature.cases.len(),
                "{category}.{name}"
            );
            let mut passed = 0;
            for id in ids {
                assert!(fixtures.contains_key(id), "{category}.{name}: unknown {id}");
                covered.insert(id.clone());
                passed += usize::from(native.contains_key(id));
            }
            assert_eq!(
                feature.status,
                support(passed, feature.cases.len()),
                "{category}.{name}"
            );
        }
    }
    assert_eq!(covered, fixtures.keys().cloned().collect());
}
