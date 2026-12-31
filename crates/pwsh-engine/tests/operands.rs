//! Every ordered operand pair is compared with pinned, typed PowerShell records.
//! Nothing in the reference data is evaluated. Rust runs only the fixed cases.
#[path = "support/operand_grid.rs"]
mod operand_grid;

use pwsh_engine::Event;
use pwsh_runtime::Frame;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use serde_json::Value as Json;
use serde_json::json;
use std::ops::ControlFlow;

fn project(frame: &Frame<'_>, value: &Value, depth: u8) -> Json {
    assert!(depth < 8, "cycle or unexpected nesting in operator result");
    let child = |item: &Value| project(frame, item, depth + 1);
    let text = match value {
        Value::Null => return json!(["Null"]),
        Value::String(s) => s.to_string(),
        Value::Utf16(s) => String::from_utf16(s).unwrap(),
        Value::Boolean(b) => if *b { "True" } else { "False" }.into(),
        Value::Byte(n) => n.to_string(),
        Value::SByte(n) => n.to_string(),
        Value::Int16(n) => n.to_string(),
        Value::UInt16(n) => n.to_string(),
        Value::Int32(n) => n.to_string(),
        Value::UInt32(n) => n.to_string(),
        Value::Int64(n) => n.to_string(),
        Value::UInt64(n) => n.to_string(),
        Value::Char(n) => n.to_string(),
        Value::Single(n) => pwsh_runtime::invariant_single(*n),
        Value::Double(n) => pwsh_runtime::invariant_double(*n),
        Value::BigInteger(n) => return json!(["BigInteger", n.to_string()]),
        Value::Decimal(n) => n.to_string(),
        Value::Object(h) => {
            return match frame.inspect(*h).unwrap() {
                Object::Array(a) => json!([
                    format!("{}[]", a.element_type()),
                    a.iter().map(child).collect::<Vec<_>>()
                ]),
                Object::Dictionary(d) => json!([
                    if d.order() == Order::Ordered {
                        "OrderedDictionary"
                    } else {
                        "Hashtable"
                    },
                    d.entries()
                        .map(|(k, v)| [child(k), child(v)])
                        .collect::<Vec<_>>()
                ]),
                other => panic!("unexpected object {other:?}"),
            };
        }
        other => panic!("unexpected operand result {other:?}"),
    };
    json!([value.scalar_type().unwrap(), text])
}

fn observe(session: &mut Session, source: &str) -> Json {
    let mut records = vec![];
    let result = pwsh_engine::execute(session, source, &[], |frame, event| {
        records.push(match event {
            Event::Success(r) => project(frame, r.value(), 0),
            Event::Error(e) => {
                let (id, message) = e.stream_record().unwrap();
                json!(["Error", id, message])
            }
            other => panic!("{source} unexpected event {other:?}"),
        });
        ControlFlow::Continue(())
    });
    assert!(
        matches!(result, Ok(ControlFlow::Continue(()))),
        "{source}: {result:?}"
    );
    Json::Array(records)
}

#[test]
fn pinned_operand_results() {
    let mut session = Session::default();
    let mut metered = Session::default();
    metered.set_execution_limits(pwsh_engine::ExecutionLimits {
        heap_bytes: Some(usize::MAX),
        ..Default::default()
    });
    let mut failures = 0;
    operand_grid::visit(
        include_str!("../../../tests/execution/operands.jsonl"),
        |source, expected| {
            let actual = observe(&mut session, source);
            assert_eq!(
                observe(&mut metered, source),
                actual,
                "heap accounting changed {source}"
            );
            if &actual != expected {
                failures += 1;
                eprintln!("{source} expected {expected}, got {actual}");
            }
        },
    );
    assert_eq!(failures, 0, "PowerShell operand results differ");
}
