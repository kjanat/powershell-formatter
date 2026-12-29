use pwsh_runtime::BoundMember;
use pwsh_runtime::Error;
use pwsh_runtime::Frame;
use pwsh_runtime::Handle;
use pwsh_runtime::MemberKind;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::ViewKind;

fn bind(frame: &mut Frame<'_>, receiver: Handle, name: &'static str) -> Result<Handle, Error> {
    frame.bind(BoundMember {
        receiver: Value::Object(receiver),
        name,
        kind: MemberKind::Method,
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
        assert_eq!(bind(&mut frame, invalid, "Add"), Err(Error::StaleHandle));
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
        let mut member = bind(&mut frame, view, "get_Count").unwrap();
        for _ in 0..10_000 {
            member = bind(&mut frame, member, "Invoke").unwrap()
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
