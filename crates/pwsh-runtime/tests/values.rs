use pwsh_runtime::*;
use std::ops::ControlFlow;

#[test]
fn scalars_and_absence() {
    let empty: Output = None;
    assert_ne!(empty, Some(Value::Null));
    assert_ne!(Value::Int32(1), Value::Int64(1));
    assert_eq!(Value::String("雪".into()), Value::String("雪".into()));
    assert_ne!(Value::String("a".into()), Value::String("A".into()));
    assert!(Decimal::new([0; 3], false, 29).is_none());
    assert_eq!(Decimal::new([u32::MAX; 3], true, 28).unwrap().scale(), 28);
}

fn mutate(frame: &mut Frame<'_>, parameter: Handle) {
    frame.set(parameter, "answer", Value::Int32(42)).unwrap();
}

#[test]
fn aliases_and_self_reference() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let a = frame.dictionary(Order::Unordered);
    let b = a;
    mutate(&mut frame, b);
    let Object::Dictionary(map) = frame.inspect(a).unwrap() else {
        panic!()
    };
    assert_eq!(map.order(), Order::Unordered);
    assert_eq!(map.get("ANSWER"), Some(&Value::Int32(42)));
    assert_eq!(map.get("missing"), None);
    frame.set(a, "Straße", Value::Int32(1)).unwrap();
    frame.set(a, "STRASSE", Value::Int32(2)).unwrap();
    let Object::Dictionary(map) = frame.inspect(a).unwrap() else {
        panic!()
    };
    assert_eq!(map.get("straße"), Some(&Value::Int32(1)));
    assert_eq!(map.get("strasse"), Some(&Value::Int32(2)));
    assert_ne!(a, frame.dictionary(Order::Unordered));
    frame.set(a, "self", Value::Object(a)).unwrap();
    frame.collect(&[Value::Object(a)]).unwrap();
    assert!(format!("{:?}", frame.inspect(a).unwrap()).contains("self"));
    // Both variable bindings have now been cleared.
    frame.collect(&[Value::Null, Value::Null]).unwrap();
    assert!(matches!(frame.inspect(b), Err(Error::StaleHandle)));
}

#[test]
fn ordered_updates_keep_first_spelling_and_position() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(Order::Ordered);
    frame.set(h, "Zulu", Value::Int32(0)).unwrap();
    frame.set(h, "Alpha", Value::Null).unwrap();
    frame.set(h, "zULU", Value::Int32(1)).unwrap();
    let Object::Dictionary(map) = frame.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(map.order(), Order::Ordered);
    assert_eq!(
        map.entries().collect::<Vec<_>>(),
        [
            (&Value::String("Zulu".into()), &Value::Int32(1)),
            (&Value::String("Alpha".into()), &Value::Null)
        ]
    );
}

#[test]
fn host_roots_preserve_children_until_last_release() {
    let mut session = Session::default();
    let (a, b, first, second) = {
        let mut frame = session.frame();
        let a = frame.array(vec![Value::Null]).unwrap();
        let b = frame.dictionary(Order::Ordered);
        frame.replace(a, 0, Value::Object(b)).unwrap();
        frame.set(b, "parent", Value::Object(a)).unwrap();
        let first = frame.retain(Value::Object(a)).unwrap();
        let second = frame.retain(Value::Object(a)).unwrap();
        (a, b, first, second)
    };
    let copy = second.clone();
    drop((first, second));
    session.collect();
    assert_eq!(copy.value(), &Value::Object(a));
    assert_eq!(session.live_objects(), 2);
    let Object::Array(values) = session.inspect(a).unwrap() else {
        panic!()
    };
    assert_eq!(values.as_ref(), &[Value::Object(b)]);
    {
        let mut frame = session.frame();
        mutate(&mut frame, b);
        frame.replace(a, 0, Value::Null).unwrap();
    }
    assert_eq!(session.live_objects(), 1);
    assert!(matches!(session.inspect(b), Err(Error::StaleHandle)));
    drop(copy);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn stale_and_foreign_edges_are_rejected_before_mutation() {
    let mut session = Session::default();
    let old = session.frame().dictionary(Order::Ordered);
    let mut other = Session::default();
    let mut foreign_frame = other.frame();
    let foreign = foreign_frame.dictionary(Order::Ordered);
    let mut frame = session.frame();
    let fresh = frame.dictionary(Order::Ordered);
    let array = frame.array(vec![Value::Null]).unwrap();
    for h in [old, foreign] {
        assert_ne!(fresh, h);
        let value = Value::Object(h);
        assert!(matches!(frame.inspect(h), Err(Error::StaleHandle)));
        assert_eq!(frame.array(vec![value.clone()]), Err(Error::StaleHandle));
        assert_eq!(
            frame.set(fresh, "bad", value.clone()),
            Err(Error::StaleHandle)
        );
        assert_eq!(
            frame.replace(array, 0, value.clone()),
            Err(Error::StaleHandle)
        );
        assert_eq!(
            frame.collect(std::slice::from_ref(&value)),
            Err(Error::StaleHandle)
        );
        assert!(matches!(frame.retain(value), Err(Error::StaleHandle)));
    }
    let Object::Array(values) = frame.inspect(array).unwrap() else {
        panic!()
    };
    assert_eq!(values.as_ref(), &[Value::Null]);
    let Object::Dictionary(map) = frame.inspect(fresh).unwrap() else {
        panic!()
    };
    assert_eq!(map.entries().count(), 0);
}

#[test]
fn early_returns_reclaim_cycles_and_preserve_host_roots() {
    fn run(session: &mut Session, cancel: bool) -> Result<ControlFlow<()>, Error> {
        let mut frame = session.frame();
        let array = frame.array(vec![Value::Null])?;
        frame.replace(array, 0, Value::Object(array))?;
        if cancel {
            return Ok(ControlFlow::Break(()));
        }
        frame.replace(array, 1, Value::Null)?;
        Ok(ControlFlow::Continue(()))
    }
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(Order::Ordered);
    let root = frame.retain(Value::Object(h)).unwrap();
    drop(frame);
    assert_eq!(run(&mut session, false), Err(Error::IndexOutOfBounds));
    assert_eq!(session.live_objects(), 1);
    assert_eq!(run(&mut session, true), Ok(ControlFlow::Break(())));
    assert_eq!(session.live_objects(), 1);
    assert!(session.inspect(h).is_ok());
    drop(root);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn deep_cycle_uses_a_worklist() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let head = frame.array(vec![Value::Null]).unwrap();
    let mut tail = head;
    for _ in 1..32_768 {
        tail = frame.array(vec![Value::Object(tail)]).unwrap();
    }
    frame.replace(head, 0, Value::Object(tail)).unwrap();
    let root = frame.retain(Value::Object(head)).unwrap();
    drop(frame);
    assert_eq!(session.live_objects(), 32_768);
    assert!(format!("{:?}", session.inspect(head).unwrap()).len() < 128);
    drop(root);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn keys_preserve_type_and_keep_objects_alive() {
    let mut session = Session::default();
    let mut f = session.frame();
    let d = f.dictionary(Order::Unordered);
    let key = f.dictionary(Order::Unordered);
    f.set_key(d, Value::Object(key), Value::Int32(1)).unwrap();
    f.set_key(key, Value::Object(d), Value::Int32(2)).unwrap();
    f.set_key(d, Value::Int32(1), Value::Int32(3)).unwrap();
    f.set_key(
        d,
        Value::Decimal(Decimal::new([10, 0, 0], false, 1).unwrap()),
        Value::Int32(4),
    )
    .unwrap();
    assert_eq!(f.set_key(d, Value::Null, Value::Null), Err(Error::NullKey));
    f.collect(&[Value::Object(d)]).unwrap();
    assert!(f.inspect(key).is_ok());
    let Object::Dictionary(map) = f.inspect(d).unwrap() else {
        panic!()
    };
    assert_eq!(map.get("1"), None);
    assert_eq!(map.get_key(&Value::Int64(1)), None);
    assert_eq!(map.get_key(&Value::Int32(1)), Some(&Value::Int32(3)));
    assert_eq!(
        map.get_key(&Value::Decimal(Decimal::new([1, 0, 0], false, 0).unwrap())),
        Some(&Value::Int32(4))
    );
    f.remove_key(d, &Value::Object(key)).unwrap();
    f.collect(&[Value::Object(d)]).unwrap();
    assert_eq!(
        f.set_key(d, Value::Object(key), Value::Null),
        Err(Error::StaleHandle)
    );
}
