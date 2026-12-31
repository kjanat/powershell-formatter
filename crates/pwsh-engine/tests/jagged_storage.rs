//! A chain of single-element arrays must retain linear type metadata.
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::run;
use pwsh_runtime::HeapUsage;
use pwsh_runtime::NamedElement;
use pwsh_runtime::Object;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn projected(depth: usize) -> usize {
    let name = format!("Int32{}", "[]".repeat(depth - 1));
    let mut next = Some(NamedElement::new(&name).unwrap());
    let mut usage = HeapUsage::default();
    while let Some(element) = next {
        element.project_arrays(&mut usage, 1, 1, 1);
        next = element.peel().map(|(child, _)| child);
    }
    usage.bytes()
}

#[test]
fn scalar_cast_and_constructor_share_element_names_and_honor_heap_limits() {
    let depth = 4096;
    let cost = projected(depth);
    assert!(cost <= 2 * projected(depth / 2));
    let ty = format!("[int{}]", "[]".repeat(depth));
    for (expr, leaf) in [
        (format!("{ty}7"), 7),
        (format!("{ty}::new({}1)", "1,".repeat(depth - 1)), 0),
    ] {
        let mut session = Session::default();
        session.set_execution_limits(ExecutionLimits {
            heap_bytes: Some(cost - 1),
            ..Default::default()
        });
        let result = run(&mut session, &expr, |_| panic!("unexpected output"));
        assert!(
            matches!(
                result,
                Err(Error::ResourceLimit {
                    resource: Resource::HeapBytes,
                    ..
                })
            ),
            "{result:?}"
        );
        assert_eq!(session.slot_count(), 0);

        // Room for the temporary singleton array that protects the result
        // from pipeline enumeration. Only the nested result stays rooted.
        session.set_execution_limits(ExecutionLimits {
            heap_bytes: Some(cost + 4096),
            ..Default::default()
        });
        let mut records = Vec::new();
        let result = run(&mut session, &format!(",({expr})"), |record| {
            records.push(record);
            Continue(())
        });
        assert_eq!(result.unwrap(), Continue(()));
        assert_eq!(records.len(), 1);
        session.collect();
        assert_eq!(session.heap_bytes(), cost);
        let mut current = records[0].value();
        for i in (0..depth).rev() {
            let Value::Object(h) = current else {
                panic!("missing array {i}")
            };
            let Object::Array(array) = session.inspect(*h).unwrap() else {
                panic!("wrong object")
            };
            assert_eq!(array.element_type().len(), 5 + 2 * i);
            assert_eq!(array.dimensions(), [1]);
            current = &array[0];
        }
        assert_eq!(current, &Value::Int32(leaf));
        drop(records);
        session.collect();
        assert_eq!(session.heap_bytes(), 0);
    }
}
