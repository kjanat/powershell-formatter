//! Native arithmetic and materialization respect the total session budget,
//! including when the per-value limits are unset.
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn eval(session: &mut Session, source: &str, bytes: usize) -> Result<Vec<Value>, Error> {
    session.set_execution_limits(ExecutionLimits {
        heap_bytes: Some(bytes),
        ..Default::default()
    });
    let mut values = Vec::new();
    let result = run(session, source, |record| {
        values.push(record.value().clone());
        Continue(())
    });
    assert_eq!(session.live_objects(), 0, "{source}");
    assert_eq!(session.heap_bytes(), 0, "{source}");
    match result {
        Ok(flow) => {
            assert_eq!(flow, Continue(()));
            Ok(values)
        }
        Err(e) => {
            assert!(values.is_empty(), "partial output for {source}");
            Err(e)
        }
    }
}

fn rejected(session: &mut Session, source: &str, bytes: usize) {
    match eval(session, source, bytes) {
        Err(Error::ResourceLimit {
            resource: Resource::HeapBytes,
            limit,
            span,
        }) => {
            assert_eq!(limit, bytes as u64);
            assert!(!span.text(source).is_empty());
        }
        result => panic!("{source}: {result:?}"),
    }
}

#[test]
fn constructors_and_ranges_reject_before_allocating_an_arena_slot() {
    for source in [
        "([int[]]::new(100000)).Count",
        "([int[,]]::new(300,300)).Count",
        "([int[][]]::new(300,300)).Count",
        "([int[][]]::new(300,0)).Count",
        "(1..100000).Count",
        "('x' * 100000).Length",
        "([char[]]('x' * 4096)).Count",
    ] {
        let mut session = Session::default();
        rejected(&mut session, source, 16_384);
        assert_eq!(session.slot_count(), 0, "{source}");
    }
    let source = "[int[][]]::new(0,1000000000).Count";
    assert_eq!(
        eval(&mut Session::default(), source, 16_384).unwrap(),
        [Value::Int32(0)]
    );
}

#[test]
fn result_and_live_operands_share_the_budget() {
    // Each array fits on its own. Holding the source and result together
    // exceeds the smaller budget, even for an array of repeated aliases.
    let mut session = Session::default();
    for (source, count, budget_slots) in [
        ("$a=1..1024; ($a + $a).Count", 2048, 2560),
        ("$a=1..1024; ($a * 2).Count", 2048, 2560),
        ("$a=1..1024; ($a -gt 0).Count", 1024, 1536),
        ("$a=1..1024; ([long[]]$a).Count", 1024, 1536),
        ("$a=1..1024; $a[(1..1024)].Count", 1023, 2560),
        ("$a=1..1024; ($a.GetEnumerator() * 2).Count", 2048, 2560),
    ] {
        let bytes = budget_slots * size_of::<Value>();
        rejected(&mut session, source, bytes);
        assert_eq!(
            eval(&mut session, source, 128_000).unwrap(),
            [Value::Int32(count)],
            "{source}"
        );
    }
}

#[test]
fn jagged_cast_charges_all_new_layers_but_alias_casts_are_free() {
    let source = "$a=1..200; $b=(,$a)*20; ([long[][]]$b).Count";
    let mut session = Session::default();
    rejected(&mut session, source, 48_000);
    assert_eq!(
        eval(&mut session, source, 160_000).unwrap(),
        [Value::Int32(20)]
    );
    assert_eq!(
        eval(
            &mut session,
            "$a=[int[]](1..200); $b=(,$a)*20; ([int[][]]$b).Count",
            48_000
        )
        .unwrap(),
        [Value::Int32(20)]
    );
}

#[test]
fn joined_aliases_and_converted_elements_charge_real_results() {
    let mut session = Session::default();
    rejected(&mut session, "('漢' * 6000).Length", 15_000);
    assert_eq!(
        eval(&mut session, "('x' * 6000).Length", 15_000).unwrap(),
        [Value::Int32(6000)]
    );
    for source in [
        "$x='a'*200; $a=(,$x)*200; ([string]$a).Length",
        "$OFS='-'*200; $a=(,'a')*200; ([string]$a).Length",
        "$x='a'*200; $a=(,$x)*200; ([char[][]]$a).Count",
        "$x='9'*200; $a=(,$x)*200; ([bigint[]]$a).Count",
    ] {
        rejected(&mut session, source, 16_384);
        eval(&mut session, source, 2_000_000).unwrap();
    }
}

#[test]
fn repeated_squaring_budgets_magnitudes_and_permits_cancellation() {
    let mut session = Session::default();
    let init = format!("$a=2n; {}", "$a=$a*$a;".repeat(16));
    let source = format!("{init} $a*$a");
    rejected(&mut session, &source, 15_000);
    assert_eq!(
        eval(
            &mut session,
            &format!("{init} ($a-$a) -eq 0n; ($a*0n) -eq 0n"),
            15_000
        )
        .unwrap(),
        [Value::Boolean(true), Value::Boolean(true)]
    );
    let rendered = format!("{init} ([string]$a).Length");
    rejected(&mut session, &rendered, 15_000);
    assert_eq!(
        eval(&mut session, &rendered, 60_000).unwrap(),
        [Value::Int32(19_729)]
    );
    let result = eval(&mut session, &source, 48_000).unwrap();
    assert!(matches!(result.as_slice(),[Value::BigInteger(n)] if n.bits()==131073));
}

#[test]
fn cursor_boxes_and_array_share_the_budget_before_allocation() {
    // The cursor allocates DictionaryEntry objects as it advances. Locate
    // the boundary on this architecture, then check the arena high-water
    // mark to distinguish a preflight from rejecting an already built array.
    for source in [
        "(@{A=1;B=2}.GetEnumerator() * 100).Count",
        "(([ordered]@{A=1;B=2}).Keys.SyncRoot * 100).Count",
    ] {
        let mut accepted = Session::default();
        assert_eq!(
            eval(&mut accepted, source, 65536).unwrap(),
            [Value::Int32(200)]
        );
        let (mut low, mut high) = (0, 65536);
        while low + 1 < high {
            let bytes = low + (high - low) / 2;
            if eval(&mut Session::default(), source, bytes).is_ok() {
                high = bytes;
            } else {
                low = bytes;
            }
        }
        let mut declined = Session::default();
        rejected(&mut declined, source, low);
        assert_eq!(declined.slot_count() + 1, accepted.slot_count(), "{source}");
    }
}
