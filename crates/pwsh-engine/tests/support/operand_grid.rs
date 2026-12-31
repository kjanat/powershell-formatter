//! Shared by the offline comparison and the pre-publication validator.
#[path = "../../../../tests/execution/operand_cases.rs"]
pub(super) mod cases;
#[path = "fingerprint.rs"]
mod fingerprint;

use cases::BINARY;
use cases::OPERANDS;
use cases::UNARY;
use serde_json::Value as Json;
use serde_json::json;
use std::collections::HashSet;

fn validate(value: &Json, depth: u8) {
    assert!(depth < 8, "unexpected operand nesting");
    let fields = value.as_array().expect("record");
    let ty = fields[0].as_str().expect("type name");
    match ty {
        "Error" if depth == 0 => {
            assert_eq!(fields.len(), 3);
            assert!(
                fields[1..]
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            );
        }
        "Null" => assert_eq!(fields.len(), 1),
        "OrderedDictionary" | "Hashtable" => {
            assert_eq!(fields.len(), 2);
            for pair in fields[1].as_array().expect("entries") {
                let pair = pair.as_array().expect("key/value pair");
                assert_eq!(pair.len(), 2);
                for child in pair {
                    validate(child, depth + 1);
                }
            }
        }
        "Object[]" => {
            assert_eq!(fields.len(), 2);
            for item in fields[1].as_array().expect("elements") {
                validate(item, depth + 1);
            }
        }
        _ => {
            assert_eq!(fields.len(), 2);
            let text = fields[1].as_str().expect("scalar payload");
            let valid = match ty {
                "String" => true,
                "Boolean" => matches!(text, "True" | "False"),
                "SByte" => text.parse::<i8>().is_ok(),
                "Byte" => text.parse::<u8>().is_ok(),
                "Int16" => text.parse::<i16>().is_ok(),
                "UInt16" | "Char" => text.parse::<u16>().is_ok(),
                "Int32" => text.parse::<i32>().is_ok(),
                "UInt32" => text.parse::<u32>().is_ok(),
                "Int64" => text.parse::<i64>().is_ok(),
                "UInt64" => text.parse::<u64>().is_ok(),
                "Single" => text
                    .parse::<f32>()
                    .is_ok_and(|v| pwsh_runtime::invariant_single(v) == text),
                "Double" => text
                    .parse::<f64>()
                    .is_ok_and(|v| pwsh_runtime::invariant_double(v) == text),
                "BigInteger" => text.parse::<num_bigint::BigInt>().is_ok(),
                "Decimal" => rust_decimal::Decimal::from_str_exact(text).is_ok(),
                _ => false,
            };
            assert!(valid, "invalid {ty} operand payload {text:?}");
        }
    }
}

fn validate_stream(expected: &Json) {
    let stream = expected.as_array().expect("output stream");
    for record in stream {
        validate(record, 0);
        if record[0] == "Error" {
            assert_eq!(
                stream.len(),
                1,
                "a single operation failed after producing output"
            );
        }
    }
}

#[test]
fn rejects_malformed_payloads() {
    for record in [
        json!([["Int32", "nonsense"]]),
        json!([["Boolean", "nonsense"]]),
        json!([["Byte", "256"]]),
        json!([["Bogus[]", []]]),
        json!([["Error", "id", "message"], ["Null"]]),
        json!([["Object[]", [["Error", "id", "message"]]]]),
    ] {
        assert!(
            std::panic::catch_unwind(|| validate_stream(&record)).is_err(),
            "{record}"
        );
    }
}

pub fn visit(data: &str, mut check: impl FnMut(&str, &Json)) {
    let mut lines = data.lines();
    let header: Json = serde_json::from_str(lines.next().unwrap()).unwrap();
    let provenance: Json = serde_json::from_str(include_str!(
        "../../../../tests/powershell-oracle/runtime-provenance.json"
    ))
    .unwrap();
    assert_eq!(header["environment"], provenance["environment"]);
    assert_eq!(
        header["environment"]["powershell"],
        include_str!("../../../../tests/powershell-oracle/fixtures/VERSION").trim()
    );
    assert_eq!(
        header["operands"],
        json!(OPERANDS.iter().map(|p| p.1).collect::<Vec<_>>())
    );
    assert_eq!(header["binary"], json!(BINARY));
    assert_eq!(header["unary"], json!(UNARY));

    assert_eq!(
        header["producer"],
        fingerprint::fingerprint(include_bytes!(
            "../../../../tests/execution/dump-operands.ps1"
        ))
    );
    assert_eq!(
        OPERANDS.iter().map(|p| p.0).collect::<HashSet<_>>().len(),
        OPERANDS.len()
    );
    let mut sources = HashSet::new();
    let mut row = |prefix: &str| {
        let expected: Vec<Json> =
            serde_json::from_str(lines.next().expect("missing operand row")).unwrap();
        assert_eq!(expected.len(), OPERANDS.len());
        for ((_, right), expected) in OPERANDS.iter().zip(expected) {
            let source = format!("{prefix} ({right})");
            assert!(
                sources.insert(source.clone()),
                "duplicate expression {source}"
            );
            validate_stream(&expected);
            check(&source, &expected);
        }
    };
    for op in BINARY {
        for (_, left) in OPERANDS {
            row(&format!("({left}) {op}"));
        }
    }
    for op in UNARY {
        row(op);
    }
    assert!(lines.next().is_none(), "orphaned operand rows");
    assert_eq!(sources.len(), 8022);
}
