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
        #[serde(rename = "activityId")]
        activity_id: i32,
        #[serde(rename = "parentId")]
        parent_id: i32,
        kind: ProgressKind,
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

pub fn decode(result: &Value) -> Result<Execution, String> {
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
    let producer = json!({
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
