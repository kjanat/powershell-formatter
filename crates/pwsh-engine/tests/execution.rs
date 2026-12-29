//! Offline execution contract. Native results are checked without a subprocess or CLR.
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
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
    String {
        value: String,
    },
    Boolean {
        value: bool,
    },
    Byte {
        value: String,
    },
    SByte {
        value: String,
    },
    Int16 {
        value: String,
    },
    UInt16 {
        value: String,
    },
    Int32 {
        value: String,
    },
    UInt32 {
        value: String,
    },
    Int64 {
        value: String,
    },
    UInt64 {
        value: String,
    },
    Decimal {
        value: String,
    },
    Single {
        value: String,
    },
    Double {
        value: String,
    },
    Array {
        element: String,
        lengths: Vec<usize>,
        #[serde(rename = "lowerBounds")]
        lower_bounds: Vec<i32>,
        items: Vec<Typed>,
    },
    Hashtable {
        entries: Vec<Entry>,
    },
    OrderedDictionary {
        entries: Vec<Entry>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: String,
    value: Typed,
}

// System.Decimal stores a 96-bit unsigned coefficient, a sign and scale 0..=28.
fn valid_decimal(value: &str) -> bool {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((_, "")) => return false,
        Some(parts) => parts,
        None => (unsigned, ""),
    };
    !whole.is_empty()
        && fraction.len() <= 28
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        && format!("{whole}{fraction}")
            .parse::<u128>()
            .is_ok_and(|n| n < 1 << 96)
}

// Array covariance allows String[] in an Object[] slot, but not Int32[].
// Both descriptors are independently checked by valid_elements.
fn compatible_element(expected: &str, actual: &str) -> bool {
    if expected == actual {
        return true;
    }
    let Some(suffix) = expected.strip_prefix("Object") else {
        return false;
    };
    actual.strip_suffix(suffix).is_some_and(|base| {
        matches!(base, "String" | "Hashtable" | "OrderedDictionary") || base.ends_with(']')
    })
}

// Type.Name appends one rank suffix per array layer, e.g. Int32[,][].
// Check the entire descriptor even when the array contains no items.
fn valid_elements(element: &str, items: &[Typed]) -> bool {
    use Typed::*;
    let mut base = element;
    let mut outer = None;
    while let Some((inner, suffix)) = base.rsplit_once('[') {
        let Some(commas) = suffix.strip_suffix(']') else {
            return false;
        };
        if commas.len() >= 32 || !commas.bytes().all(|b| b == b',') {
            return false;
        }
        outer.get_or_insert((inner, commas.len() + 1));
        base = inner;
    }
    let accepts: fn(&Typed) -> bool = match base {
        "Object" => |_| true,
        "String" => |v| matches!(v, String { .. } | Null {}),
        "Hashtable" => |v| matches!(v, Hashtable { .. } | Null {}),
        "OrderedDictionary" => |v| matches!(v, OrderedDictionary { .. } | Null {}),
        "Boolean" => |v| matches!(v, Boolean { .. }),
        "Byte" => |v| matches!(v, Byte { .. }),
        "SByte" => |v| matches!(v, SByte { .. }),
        "Int16" => |v| matches!(v, Int16 { .. }),
        "UInt16" => |v| matches!(v, UInt16 { .. }),
        "Int32" => |v| matches!(v, Int32 { .. }),
        "UInt32" => |v| matches!(v, UInt32 { .. }),
        "Int64" => |v| matches!(v, Int64 { .. }),
        "UInt64" => |v| matches!(v, UInt64 { .. }),
        "Decimal" => |v| matches!(v, Decimal { .. }),
        "Single" => |v| matches!(v, Single { .. }),
        "Double" => |v| matches!(v, Double { .. }),
        _ => return false,
    };
    let Some((inner, rank)) = outer else {
        return items.iter().all(accepts);
    };
    items.iter().all(|item| match item {
        Null {} => true,
        Array {
            element, lengths, ..
        } => lengths.len() == rank && compatible_element(inner, element),
        _ => false,
    })
}

impl Typed {
    fn valid(&self) -> bool {
        match self {
            Self::Byte { value } => value.parse::<u8>().is_ok(),
            Self::SByte { value } => value.parse::<i8>().is_ok(),
            Self::Int16 { value } => value.parse::<i16>().is_ok(),
            Self::UInt16 { value } => value.parse::<u16>().is_ok(),
            Self::Int32 { value } => value.parse::<i32>().is_ok(),
            Self::UInt32 { value } => value.parse::<u32>().is_ok(),
            Self::Int64 { value } => value.parse::<i64>().is_ok(),
            Self::UInt64 { value } => value.parse::<u64>().is_ok(),
            Self::Decimal { value } => valid_decimal(value),
            Self::Single { value } | Self::Double { value }
                if matches!(value.as_str(), "NaN" | "Infinity" | "-Infinity") =>
            {
                true
            }
            Self::Single { value } => value.parse::<f32>().is_ok_and(f32::is_finite),
            Self::Double { value } => value.parse::<f64>().is_ok_and(f64::is_finite),
            Self::Array {
                lengths,
                lower_bounds,
                items,
                element,
            } => {
                !lengths.is_empty()
                    && lengths.len() == lower_bounds.len()
                    && lengths.iter().copied().try_fold(1, usize::checked_mul) == Some(items.len())
                    && valid_elements(element, items)
                    && items.iter().all(Self::valid)
            }
            Self::Hashtable { entries } | Self::OrderedDictionary { entries } => {
                entries.iter().all(|entry| entry.value.valid())
            }
            Self::Null {} | Self::String { .. } | Self::Boolean { .. } => true,
        }
    }
}

fn decode(result: &Value) -> Result<Execution, String> {
    let execution: Execution = serde_json::from_value(result.clone()).map_err(|e| e.to_string())?;
    match execution.termination {
        Termination::Completed { status: 0 }
        | Termination::Throw { status: 1, .. }
        | Termination::Exit { .. } => {}
        _ => return Err("invalid termination.status".into()),
    }
    for (index, record) in execution.records.iter().enumerate() {
        if let Record::Success { value } | Record::Information { value } = record
            && !value.valid()
        {
            return Err(format!("invalid records[{index}].value"));
        }
    }
    Ok(execution)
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
        let typed = decode(&fixture["result"]).unwrap_or_else(|e| panic!("{name}: {e}"));
        compare(name, &json!(typed)).unwrap();
    }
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
    let native: BTreeMap<String, Value> = [
        "object-alias",
        "parameter-mutation",
        "empty",
        "null",
        "throw",
    ]
    .into_iter()
    .map(|case| {
        let fixture = &fixtures[case];
        assert_eq!(fixture["input"], json!([]));
        (
            case.to_owned(),
            native_result(fixture["source"].as_str().unwrap()),
        )
    })
    .collect();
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

fn native_result(source: &str) -> Value {
    use pwsh_runtime::Value as RuntimeValue;
    use std::ops::ControlFlow;
    let mut session = pwsh_runtime::Session::default();
    let mut records = Vec::new();
    let result = pwsh_engine::run(&mut session, source, |record| {
        let value = match record.value() {
            RuntimeValue::Int32(n) => Typed::Int32 {
                value: n.to_string(),
            },
            RuntimeValue::Null => Typed::Null {},
            other => panic!("unexpected output {other:?}"),
        };
        records.push(Record::Success { value });
        ControlFlow::Continue(())
    });
    let termination = match result {
        Ok(ControlFlow::Continue(())) => Termination::Completed { status: 0 },
        Err(pwsh_engine::Error::Throw { value, .. }) => {
            let RuntimeValue::String(message) = value.value() else {
                panic!("expected string throw")
            };
            Termination::Throw {
                status: 1,
                id: message.to_string(),
            }
        }
        other => panic!("unexpected termination {other:?}"),
    };
    assert_eq!(session.live_objects(), 0);
    json!(Execution {
        records,
        termination
    })
}
