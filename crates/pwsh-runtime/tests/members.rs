use pwsh_runtime::BoundMember;
use pwsh_runtime::Error;
use pwsh_runtime::Frame;
use pwsh_runtime::Handle;
use pwsh_runtime::Object;
use pwsh_runtime::Operation;
use pwsh_runtime::Order;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::VariableKind;
use pwsh_runtime::ViewKind;

fn bind(frame: &mut Frame<'_>, receiver: Handle, operation: Operation) -> Result<Handle, Error> {
    frame.bind(BoundMember {
        receiver: Value::Object(receiver),
        operation,
    })
}

#[test]
fn captures_reject_stale_foreign_and_non_dictionary_view_handles() {
    let mut session = Session::default();
    let mut other = Session::default();
    let foreign = other.frame().dictionary(Order::Ordered);
    let expired = session.frame().dictionary(Order::Unordered);
    let mut frame = session.frame();
    let array = frame.array(Vec::new()).unwrap();
    for invalid in [expired, foreign] {
        assert_eq!(
            bind(&mut frame, invalid, Operation::Add),
            Err(Error::StaleHandle)
        );
        assert_eq!(frame.view(invalid, ViewKind::Keys), Err(Error::StaleHandle));
    }
    assert_eq!(
        frame.view(array, ViewKind::Values),
        Err(Error::ExpectedDictionary)
    );
    assert_eq!(frame.live_objects(), 1);
}

#[test]
fn view_and_nested_bound_members_trace_the_same_graph_iteratively() {
    let mut session = Session::default();
    let (root, dict) = {
        let mut frame = session.frame();
        let dict = frame.dictionary(Order::Unordered);
        let view = frame.view(dict, ViewKind::Values).unwrap();
        let mut member = bind(&mut frame, view, Operation::ReadCount).unwrap();
        for _ in 0..10_000 {
            member = bind(&mut frame, member, Operation::Invoke).unwrap()
        }
        frame.set(dict, "cycle", Value::Object(member)).unwrap();
        frame.collect(&[Value::Object(member)]).unwrap();
        (frame.retain(Value::Object(member)).unwrap(), dict)
    };
    let copy = root.clone();
    drop(root);
    session.collect();
    assert_eq!(session.live_objects(), 10_003);
    let Object::Dictionary(d) = session.inspect(dict).unwrap() else {
        panic!()
    };
    assert_eq!(d.get("cycle"), Some(copy.value()));
    drop(copy);
    session.collect();
    assert_eq!(session.live_objects(), 0);
    assert_eq!(session.inspect(dict).unwrap_err(), Error::StaleHandle);
}

#[test]
fn adapted_state_rejects_mismatched_and_stale_edges() {
    use pwsh_runtime::CursorKind;
    use pwsh_runtime::Enumerator;
    use pwsh_runtime::Error;
    use pwsh_runtime::Session;
    use pwsh_runtime::Value;
    let mut session = Session::default();
    let mut frame = session.frame();
    let a = frame.array(vec![Value::Null]).unwrap();
    let mut state = Enumerator {
        kind: CursorKind::Runes,
        source: Value::Object(a),
        version: 0,
        start: 0,
        next: 0,
        end: 1,
        finished: false,
        current: None,
    };
    assert_eq!(
        frame.enumerator(state.clone()),
        Err(Error::InvalidElementType)
    );
    state.kind = CursorKind::Array;
    state.end = usize::MAX;
    assert_eq!(
        frame.enumerator(state.clone()),
        Err(Error::IndexOutOfBounds)
    );
    state.end = 1;
    let e = frame.enumerator(state.clone()).unwrap();
    let cell = frame.reference(Value::Object(e)).unwrap();
    frame.replace(a, 0, Value::Object(cell)).unwrap();
    frame.collect(&[Value::Object(e)]).unwrap();
    assert_eq!(frame.live_objects(), 3);
    frame.collect(&[]).unwrap();
    assert_eq!(frame.live_objects(), 0);
    assert_eq!(frame.enumerator(state), Err(Error::StaleHandle));
    assert_eq!(
        frame.reference(Value::Object(cell)),
        Err(Error::StaleHandle)
    );
}

#[test]
fn reference_aliases_trace_the_cell_and_reclaim_cycles() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let cell = frame.reference(Value::Int32(1)).unwrap();
    let first = frame
        .capture_reference(cell, VariableKind::Local, "First".into())
        .unwrap();
    let next = frame
        .capture_reference(first, VariableKind::Local, "Next".into())
        .unwrap();
    frame.set_reference(next, Value::Object(next)).unwrap();
    frame.collect(&[Value::Object(first)]).unwrap();
    assert_eq!(frame.live_objects(), 3);
    assert_eq!(frame.reference_value(first), Ok(&Value::Object(next)));
    frame.collect(&[Value::Object(next)]).unwrap();
    assert_eq!(frame.live_objects(), 2);
    assert_eq!(frame.reference_value(first), Err(Error::StaleHandle));
    assert_eq!(
        frame.capture_reference(first, VariableKind::Local, "Expired".into()),
        Err(Error::StaleHandle)
    );
    frame.collect(&[]).unwrap();
    assert_eq!(frame.live_objects(), 0);
}

#[test]
fn utf16_rune_cursor_boundaries_respect_pairs_and_lone_surrogates() {
    use pwsh_runtime::CursorKind;
    use pwsh_runtime::Enumerator;
    let mut session = Session::default();
    let mut frame = session.frame();
    let mut state = Enumerator {
        kind: CursorKind::Runes,
        source: Value::Utf16([0xdfff, 0xd83d, 0xdca1, 0xd800].into()),
        version: 0,
        start: 0,
        end: 4,
        next: 1,
        current: None,
        finished: false,
    };
    let cursor = frame.enumerator(state.clone()).unwrap();
    state.next = 2;
    assert_eq!(
        frame.update_enumerator(cursor, state.clone()),
        Err(Error::InvalidElementType)
    );
    state.next = 3;
    frame.update_enumerator(cursor, state.clone()).unwrap();
    state.start = 2;
    assert_eq!(
        frame.enumerator(state.clone()),
        Err(Error::InvalidElementType)
    );
    state.start = 0;
    state.next = 1;
    state.end = 2;
    assert_eq!(frame.enumerator(state), Err(Error::InvalidElementType));
}
