use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
const PIN: &str = include_str!("../../../../tests/powershell-oracle/fixtures/VERSION");
const MANIFEST: &str = include_str!("../../../../tests/execution/manifest.json");
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Execution {
    pub records: Vec<Record>,
    pub termination: Termination,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Termination {
    Completed { status: i32 },
    Throw { status: i32, id: String },
    Exit { status: i32 },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "stream", rename_all = "lowercase", deny_unknown_fields)]
pub enum Record {
    Success {
        value: Typed,
    },
    Error {
        id: String,
        message: String,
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
        // The capture host always writes nullable fields, even when null.
        #[serde(deserialize_with = "Option::deserialize")]
        activity: Option<String>,
        #[serde(rename = "activityId")]
        activity_id: i32,
        #[serde(rename = "parentId")]
        parent_id: i32,
        kind: ProgressKind,
        #[serde(rename = "currentOperation", deserialize_with = "Option::deserialize")]
        current_operation: Option<String>,
        #[serde(rename = "secondsRemaining")]
        seconds_remaining: i32,
        status: String,
        percent: i32,
    },
}

#[derive(Deserialize, Serialize)]
pub enum ProgressKind {
    Processing,
    Completed,
}

// Invariant numeric strings preserve precision across JSON implementations.
#[derive(Deserialize, Serialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum Typed {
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
pub struct Entry {
    pub key: String,
    pub value: Typed,
}

fn canonical_integer<T: std::str::FromStr + ToString>(value: &str) -> bool {
    value.parse::<T>().is_ok_and(|n| n.to_string() == value)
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
        && (whole == "0" || !whole.starts_with('0'))
        && fraction.len() <= 28
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        && format!("{whole}{fraction}")
            .parse::<u128>()
            .is_ok_and(|n| n < 1 << 96 && (n != 0 || !value.starts_with('-')))
}

// Array covariance allows String[] in an Object[] slot, but not Int32[].
// Both descriptors are independently checked by valid_elements.
fn compatible_element(expected: &str, actual: &str) -> bool {
    if expected == actual {
        return true;
    }
    let Some(suffix) = expected.strip_prefix("Object") else {
        // CLR integral array types of the same width are interchangeable.
        // Match all rank suffixes too, including nested array descriptors.
        fn reduced(name: &str) -> Option<(u8, &str)> {
            let (base, suffix) = name.split_at(name.find('[').unwrap_or(name.len()));
            let bits = match base {
                "SByte" | "Byte" => 8,
                "Int16" | "UInt16" => 16,
                "Int32" | "UInt32" => 32,
                "Int64" | "UInt64" => 64,
                _ => return None,
            };
            Some((bits, suffix))
        }
        return reduced(expected).is_some_and(|ty| Some(ty) == reduced(actual));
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
            element,
            lengths,
            lower_bounds,
            ..
        } => {
            // A [] slot requires a zero-based vector. Nonzero rank-one
            // bounds describe a different CLR array type, written [*].
            lengths.len() == rank
                && (rank != 1 || lower_bounds.as_slice() == [0])
                && compatible_element(inner, element)
        }
        _ => false,
    })
}

impl Typed {
    fn valid(&self) -> bool {
        match self {
            Self::Byte { value } => canonical_integer::<u8>(value),
            Self::SByte { value } => canonical_integer::<i8>(value),
            Self::Int16 { value } => canonical_integer::<i16>(value),
            Self::UInt16 { value } => canonical_integer::<u16>(value),
            Self::Int32 { value } => canonical_integer::<i32>(value),
            Self::UInt32 { value } => canonical_integer::<u32>(value),
            Self::Int64 { value } => canonical_integer::<i64>(value),
            Self::UInt64 { value } => canonical_integer::<u64>(value),
            Self::Decimal { value } => valid_decimal(value),
            Self::Single { value } | Self::Double { value }
                if matches!(value.as_str(), "NaN" | "Infinity" | "-Infinity") =>
            {
                true
            }
            Self::Single { value } => value
                .parse::<f32>()
                .is_ok_and(|n| pwsh_runtime::invariant_single(n) == *value),
            Self::Double { value } => value
                .parse::<f64>()
                .is_ok_and(|n| pwsh_runtime::invariant_double(n) == *value),
            Self::Array {
                lengths,
                lower_bounds,
                items,
                element,
            } => {
                (1..=32).contains(&lengths.len())
                    && lengths.len() == lower_bounds.len()
                    && lengths.iter().zip(lower_bounds).all(|(&length, &lower)| {
                        // CLR Array.MaxLength and a representable inclusive upper bound.
                        length <= 0x7fff_ffc7
                            && (length == 0 || lower.checked_add((length - 1) as i32).is_some())
                    })
                    && lengths.iter().copied().try_fold(1, usize::checked_mul) == Some(items.len())
                    && valid_elements(element, items)
                    && items.iter().all(Self::valid)
            }
            Self::Hashtable { entries } => {
                // Capture sorts with StringComparer.Ordinal over UTF-16 code units.
                entries
                    .windows(2)
                    .all(|pair| pair[0].key.encode_utf16().lt(pair[1].key.encode_utf16()))
                    && entries.iter().all(|entry| entry.value.valid())
            }
            Self::OrderedDictionary { entries } => {
                let mut keys = std::collections::BTreeSet::new();
                entries
                    .iter()
                    .all(|entry| keys.insert(&entry.key) && entry.value.valid())
            }
            Self::Null {} | Self::String { .. } | Self::Boolean { .. } => true,
        }
    }
}

pub fn decode(result: &Value) -> Result<Execution, String> {
    let execution: Execution = serde_json::from_value(result.clone()).map_err(|e| e.to_string())?;
    match execution.termination {
        Termination::Completed { status: 0 }
        | Termination::Throw { status: 1, .. }
        | Termination::Exit { .. } => {}
        _ => return Err("invalid termination.status".into()),
    }
    for (index, record) in execution.records.iter().enumerate() {
        if let Record::Progress {
            activity,
            activity_id,
            kind,
            parent_id,
            status,
            percent,
            ..
        } = record
            && ((activity.is_none() && !matches!(kind, ProgressKind::Completed))
                || activity.as_deref() == Some("")
                || status.is_empty()
                || *activity_id < 0
                || *parent_id < -1
                || activity_id == parent_id
                || !(-1..=100).contains(percent))
        {
            return Err(format!("invalid records[{index}] progress"));
        }
        if let Record::Success { value } | Record::Information { value } = record
            && !value.valid()
        {
            return Err(format!("invalid records[{index}].value"));
        }
    }
    Ok(execution)
}

// FNV-1a tracks accidental producer drift, independently of the recording.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

pub fn validate(snapshot: &Value) -> Result<(), String> {
    let manifest: Value = serde_json::from_str(MANIFEST).map_err(|e| e.to_string())?;
    if snapshot["version"] != PIN.trim()
        || snapshot["culture"] != manifest["culture"]
        || manifest["culture"] != "en-US"
        || !manifest["timeoutMs"]
            .as_u64()
            .is_some_and(|t| (1..=60000).contains(&t))
    {
        return Err("wrong PowerShell version, culture or timeout".into());
    }
    let baseline: Value = serde_json::from_str(include_str!(
        "../../../../tests/powershell-oracle/runtime-provenance.json"
    ))
    .map_err(|e| e.to_string())?;
    let producer = json!({
        "environment": baseline["environment"],
        "environment.py": fingerprint(include_bytes!("../../../../tests/powershell-oracle/environment.py")),
        "require-version.ps1": fingerprint(include_bytes!("../../../../tests/powershell-oracle/require-version.ps1")),
        "dump-execution.ps1": fingerprint(include_bytes!("../../../../tests/execution/dump-execution.ps1")),
        "Publish.ps1": fingerprint(include_bytes!("../../../../tests/execution/Publish.ps1")),
        "Worker.cs": fingerprint(include_bytes!("../../../../tests/execution/Worker.cs")),
        "Capture.cs": fingerprint(include_bytes!("../../../../tests/execution/Capture.cs")),
        "manifest.json": fingerprint(MANIFEST.as_bytes())
    });
    if snapshot["provenance"] != producer {
        return Err("execution provenance changed, review and refresh the recording".into());
    }
    let cases = manifest["cases"]
        .as_object()
        .ok_or("missing manifest cases")?;
    let fixtures = snapshot["cases"]
        .as_object()
        .ok_or("missing snapshot cases")?;
    if cases.is_empty() || cases.len() != fixtures.len() {
        return Err("case inventory differs".into());
    }
    for (name, example) in cases {
        let fixture = fixtures
            .get(name)
            .ok_or_else(|| format!("missing case {name}"))?;
        if !example["source"].as_str().is_some_and(|s| !s.is_empty())
            || !example["input"]
                .as_array()
                .is_some_and(|a| a.iter().all(Value::is_string))
            || example["source"] != fixture["source"]
            || example["input"] != fixture["input"]
        {
            return Err(format!("{name}: invalid source or inputs"));
        }
        let typed = decode(&fixture["result"]).map_err(|e| format!("{name}: {e}"))?;
        if json!(typed) != fixture["result"] {
            return Err(format!("{name}: lossy snapshot decoding"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clr_array_dimensions() {
        let valid = |lengths: Vec<usize>, lower_bounds: Vec<i32>, count| {
            Typed::Array {
                element: "Object".into(),
                lengths,
                lower_bounds,
                items: (0..count).map(|_| Typed::Null {}).collect(),
            }
            .valid()
        };
        assert!(valid(vec![1; 32], vec![0; 32], 1));
        assert!(valid(vec![2], vec![i32::MAX - 1], 2));
        assert!(!valid(vec![1; 33], vec![0; 33], 1));
        assert!(!valid(vec![2], vec![i32::MAX], 2));
        assert!(!valid(vec![0, usize::MAX], vec![0, 0], 0));
    }

    #[test]
    fn dictionary_keys_must_be_unique() {
        for kind in ["Hashtable", "OrderedDictionary"] {
            let item = json!({"key":"same","value":{"type":"Null"}});
            let value: Typed = serde_json::from_value(json!({
                "type":kind,"entries":[item, item]
            }))
            .unwrap();
            assert!(!value.valid());
        }
    }

    #[test]
    fn progress_fields_follow_write_progress() {
        let result = json!({
            "records":[{
                "stream":"progress","activity":"Copy","activityId":1,"parentId":-1,
                "kind":"Processing","status":"Working","percent":-1,
                "currentOperation":null,"secondsRemaining":-1
            }],
            "termination":{"kind":"completed","status":0}
        });
        assert!(decode(&result).is_ok());
        let mut completed = result.clone();
        completed["records"][0]["activity"] = json!(null);
        assert!(decode(&completed).is_err());
        completed["records"][0]["kind"] = json!("Completed");
        completed["records"][0]["secondsRemaining"] = json!(-42);
        assert!(decode(&completed).is_ok());
        for field in ["activity", "currentOperation"] {
            let mut missing = completed.clone();
            missing["records"][0].as_object_mut().unwrap().remove(field);
            assert!(decode(&missing).is_err(), "{field}");
        }
        for (field, invalid) in [
            ("activity", json!("")),
            ("status", json!("")),
            ("activityId", json!(-1)),
            ("parentId", json!(-2)),
            ("parentId", json!(1)),
            ("percent", json!(-2)),
            ("percent", json!(101)),
        ] {
            let mut bad = result.clone();
            bad["records"][0][field] = invalid;
            assert!(decode(&bad).is_err(), "{field}");
        }
    }

    #[test]
    fn invariant_numeric_text() {
        for (kind, text, valid) in [
            ("Byte", "+1", false),
            ("Int32", "01", false),
            ("Decimal", "-0.00", false),
            ("Decimal", "0.00", true),
            ("Single", "1E-45", true),
            ("Double", "5E-324", true),
            ("Double", "-0", true),
            ("Double", "1E-500", false),
            ("Single", "1E-50", false),
            ("Double", "1.", false),
            ("Single", ".1", false),
            ("Double", "inf", false),
            ("Double", "1E+00", false),
            ("Single", "1.234567890123456789", false),
        ] {
            let value: Typed = serde_json::from_value(json!({"type":kind,"value":text})).unwrap();
            assert_eq!(value.valid(), valid, "{kind} {text}");
        }
    }
}
