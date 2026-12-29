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
fn ordered_updates_replace_spelling_and_keep_position() {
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
            (&Value::String("zULU".into()), &Value::Int32(1)),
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
    assert_eq!(map.get_key(f.key(&Value::Int64(1))), None);
    assert_eq!(map.get_key(f.key(&Value::Int32(1))), Some(&Value::Int32(3)));
    assert_eq!(
        map.get_key(f.key(&Value::Decimal(Decimal::new([1, 0, 0], false, 0).unwrap()))),
        Some(&Value::Int32(4))
    );
    f.remove_key(d, &Value::Object(key)).unwrap();
    f.collect(&[Value::Object(d)]).unwrap();
    assert_eq!(
        f.set_key(d, Value::Object(key), Value::Null),
        Err(Error::StaleHandle)
    );
}

#[test]
fn detached_list_and_read_only_wrappers_share_state_but_not_identity() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let map = frame.dictionary(Order::Ordered);
    frame.set(map, "A", Value::Int32(1)).unwrap();
    let alias = frame.read_only(map).unwrap();
    let other = frame.read_only(alias).unwrap();
    assert_ne!(map, alias);
    assert_ne!(alias, other);
    assert_eq!(
        frame.set_key_at(alias, 0, Value::Int32(99)),
        Err(Error::ReadOnly)
    );
    let list = frame.view(map, ViewKind::Entries).unwrap();
    assert_eq!(frame.view(other, ViewKind::Entries).unwrap(), list);
    assert_ne!(
        frame.view(other, ViewKind::Keys).unwrap(),
        frame.view(other, ViewKind::Keys).unwrap()
    );
    let first = frame.list_range(list, 0, 1).unwrap();
    let nested = frame.list_range(first, 0, 1).unwrap();
    frame.set(map, "a", Value::Int32(2)).unwrap();
    let Object::Dictionary(d) = frame.inspect(other).unwrap() else {
        panic!()
    };
    assert_eq!(
        d.original_key(frame.key(&Value::String("a".into()))),
        Some(&Value::String("A".into()))
    );
    assert_eq!(d.entries().next().unwrap().0, &Value::String("a".into()));
    assert_eq!(frame.list_count(nested), Err(Error::InvalidRange));
    assert_eq!(frame.list_root(nested), Ok(list));
    assert_eq!(frame.list_capacity(nested), frame.list_capacity(list));

    let replacement = frame
        .entry(Value::String("X".into()), Value::Int32(3))
        .unwrap();
    frame
        .splice_list(list, 0, 1, vec![Value::Object(replacement)])
        .unwrap();
    frame.set_key_at(map, 0, Value::Int32(4)).unwrap();
    assert_eq!(
        frame.set(map, "a", Value::Int32(5)),
        Err(Error::IndexOutOfBounds)
    );
    frame.collect(&[Value::Object(other)]).unwrap();
    let Object::Dictionary(d) = frame.inspect(other).unwrap() else {
        panic!()
    };
    assert_eq!(d.entries().len(), 1);
    assert_eq!(d.get("x"), Some(&Value::Int32(4)));
    assert_eq!(d.get("A"), Some(&Value::Int32(5)));
    assert!(matches!(frame.inspect(alias), Err(Error::StaleHandle)));
}

#[test]
fn direct_entries_follow_shifted_slots_while_copies_and_replacements_detach() {
    let mut session = Session::default();
    let mut f = session.frame();
    let d = f.dictionary(Order::Ordered);
    f.set(d, "A", Value::Int32(1)).unwrap();
    let l = f.view(d, ViewKind::Entries).unwrap();
    let r = f.list_range(l, 0, 1).unwrap();
    let Value::Object(entry) = f.list_item(r, 0).unwrap() else {
        panic!()
    };
    assert_eq!(f.list_item(l, 0), Ok(Value::Object(entry)));
    let Value::Object(copy) = f.copy_entry(Value::Object(entry)).unwrap() else {
        panic!()
    };
    assert_ne!(copy, entry);
    f.set_entry(copy, false, Value::Int32(2)).unwrap();
    let before = f.list_version(l).unwrap();
    f.set_entry(entry, false, Value::Int32(3)).unwrap();
    assert_eq!(f.list_version(l).unwrap(), before);
    assert_eq!(f.list_item(r, 0).unwrap(), Value::Object(entry));
    f.insert_key(d, 0, Value::String("B".into()), Value::Int32(4))
        .unwrap();
    f.collect(&[Value::Object(l)]).unwrap();
    assert!(matches!(f.inspect(copy), Err(Error::StaleHandle)));
    assert_eq!(f.list_item(l, 1).unwrap(), Value::Object(entry));
    f.set_entry(entry, false, Value::Int32(5)).unwrap();
    let Object::Dictionary(map) = f.inspect(d).unwrap() else {
        panic!()
    };
    assert_eq!(map.get("A"), Some(&Value::Int32(1)));
    assert_eq!(map.entries().nth(1).unwrap().1, &Value::Int32(5));
    f.remove_key_at(d, 0).unwrap();
    f.set_key_at(d, 0, Value::Int32(6)).unwrap();
    f.set_entry(entry, false, Value::Int32(7)).unwrap();
    let Object::Dictionary(map) = f.inspect(d).unwrap() else {
        panic!()
    };
    assert_eq!(map.get("A"), Some(&Value::Int32(6)));
    assert_eq!(map.entries().next().unwrap().1, &Value::Int32(6));
    let Value::Object(replacement) = f.list_item(l, 0).unwrap() else {
        panic!()
    };
    assert_ne!(entry, replacement);
    f.collect(&[Value::Object(replacement)]).unwrap();
    assert_eq!(f.live_objects(), 1);
    let unrelated = f.dictionary(Order::Ordered);
    f.set_entry(replacement, false, Value::Int32(8)).unwrap();
    let Object::Dictionary(map) = f.inspect(unrelated).unwrap() else {
        panic!()
    };
    assert_eq!(map.entries().len(), 0);
}

#[test]
fn only_live_list_slots_trace_shared_entry_boxes() {
    let mut session = Session::default();
    let mut f = session.frame();
    let a = f.dictionary(Order::Ordered);
    let b = f.dictionary(Order::Ordered);
    f.set(a, "A", Value::Int32(1)).unwrap();
    let left = f.view(a, ViewKind::Entries).unwrap();
    let right = f.view(b, ViewKind::Entries).unwrap();
    let entry = f.list_item(left, 0).unwrap();
    let Value::Object(h) = entry else { panic!() };
    f.splice_list(right, 0, 0, vec![entry.clone(), entry.clone()])
        .unwrap();
    f.set_entry(h, false, Value::Int32(2)).unwrap();
    for owner in [a, b] {
        let Object::Dictionary(d) = f.inspect(owner).unwrap() else {
            panic!()
        };
        assert!(d.entries().all(|(_, v)| v == &Value::Int32(2)));
    }
    f.splice_list(left, 0, 1, vec![]).unwrap();
    f.splice_list(right, 0, 1, vec![]).unwrap();
    f.collect(&[Value::Object(right)]).unwrap();
    assert!(matches!(f.inspect(a), Err(Error::StaleHandle)));
    assert_eq!(f.list_item(right, 0).unwrap(), entry);
    f.set_entry(h, false, Value::Object(b)).unwrap();
    let Object::Dictionary(d) = f.inspect(b).unwrap() else {
        panic!()
    };
    assert_eq!(d.entries().next().unwrap().1, &Value::Object(b));
    f.splice_list(right, 0, 1, vec![]).unwrap();
    f.collect(&[Value::Object(right)]).unwrap();
    assert!(matches!(f.inspect(h), Err(Error::StaleHandle)));
    assert_eq!(f.live_objects(), 2);
    f.collect(&[]).unwrap();
    assert_eq!(f.live_objects(), 0);
}

#[test]
fn rejected_list_splice_does_not_register_an_entry_owner() {
    let mut session = Session::default();
    let mut f = session.frame();
    let h = f.dictionary(Order::Unordered);
    let list = f.view(h, ViewKind::Entries).unwrap();
    let entry = f.entry(Value::String("A".into()), Value::Null).unwrap();
    assert_eq!(
        f.splice_list(list, 0, 0, vec![Value::Object(entry)]),
        Err(Error::ExpectedDictionary)
    );
    f.set_entry(entry, false, Value::Int32(1)).unwrap();
    assert_eq!(f.list_count(list), Ok(0));
}

#[test]
fn utf16_keys_fold_scalars_and_preserve_unpaired_units() {
    let utf16 = |units: &[u16]| Value::Utf16(units.into());
    // Deseret capital and small LONG I between two isolated surrogates.
    let upper = utf16(&[0xdc00, 0xd801, 0xdc00, 0xd800]);
    let lower = utf16(&[0xdc00, 0xd801, 0xdc28, 0xd800]);
    let mut session = Session::default();
    assert!(session.key(&upper).matches(&lower));
    assert!(!upper.clr_equals(&lower));
    assert!(
        !session
            .key(&upper)
            .matches(&utf16(&[0xdc00, 0xd801, 0xdc28, 0xd801]))
    );
    assert!(!session.key(&upper).matches(&Value::String("�𐐨�".into())));
    let mut frame = session.frame();
    for order in [Order::Ordered, Order::Unordered] {
        let h = frame.dictionary(order);
        frame.set_key(h, upper.clone(), Value::Int32(1)).unwrap();
        frame.set_key(h, lower.clone(), Value::Int32(2)).unwrap();
        frame.set_key(h, utf16(&[65]), Value::Int32(3)).unwrap();
        let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
            panic!()
        };
        assert_eq!(d.entries().len(), 2);
        assert_eq!(d.get_key(frame.key(&upper)), Some(&Value::Int32(2)));
        assert_eq!(d.get("a"), Some(&Value::Int32(3)));
        assert_eq!(
            d.get_key(frame.key(&Value::String("a".into()))),
            Some(&Value::Int32(3))
        );
        frame.remove_key(h, &lower).unwrap();
        frame.remove(h, "a").unwrap();
        let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
            panic!()
        };
        assert_eq!(d.entries().len(), 0);
    }
}

#[test]
fn dictionary_entry_key_equality_is_iterative_and_keeps_reference_identity() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let x = frame.array(vec![Value::Int32(1)]).unwrap();
    let y = frame.array(vec![Value::Int32(1)]).unwrap();
    let boxed = |frame: &mut Frame<'_>, v| {
        Value::Object(frame.entry(Value::String("x".into()), v).unwrap())
    };
    let mut a = boxed(&mut frame, Value::Object(x));
    let mut b = boxed(&mut frame, Value::Object(x));
    let other = boxed(&mut frame, Value::Object(y));
    assert!(!frame.equals(&a, &other));
    for _ in 0..8192 {
        a = boxed(&mut frame, a);
        b = boxed(&mut frame, b);
    }
    for order in [Order::Unordered, Order::Ordered] {
        let d = frame.dictionary(order);
        frame.set_key(d, a.clone(), Value::Int32(42)).unwrap();
        frame.set_key(d, b.clone(), Value::Int32(43)).unwrap();
        let Object::Dictionary(map) = frame.inspect(d).unwrap() else {
            panic!()
        };
        assert_eq!(map.entries().len(), 1);
        assert_eq!(map.get_key(frame.key(&a)), Some(&Value::Int32(43)));
        frame.remove_key(d, &b).unwrap();
        let Object::Dictionary(map) = frame.inspect(d).unwrap() else {
            panic!()
        };
        assert_eq!(map.entries().len(), 0);
    }
    let cycle = |frame: &mut Frame<'_>| {
        let h = frame.entry(Value::Int32(1), Value::Null).unwrap();
        frame.set_entry(h, false, Value::Object(h)).unwrap();
        Value::Object(h)
    };
    let a = cycle(&mut frame);
    let b = cycle(&mut frame);
    assert!(frame.equals(&a, &b));
    drop(frame);
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn searching_an_ordered_range_does_not_allocate_entry_boxes() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let d = frame.dictionary(Order::Ordered);
    for n in 0..256 {
        frame.set_key(d, Value::Int32(n), Value::Int32(n)).unwrap();
    }
    let entries = frame.view(d, ViewKind::Entries).unwrap();
    let window = frame.list_range(entries, 10, 200).unwrap();
    let query = Value::Object(frame.entry(Value::Int32(12), Value::Int32(12)).unwrap());
    let before = frame.live_objects();
    assert_eq!(
        frame
            .list_matches(window, &query)
            .unwrap()
            .position(std::convert::identity),
        Some(2)
    );
    assert_eq!(
        frame
            .list_matches(entries, &query)
            .unwrap()
            .rposition(std::convert::identity),
        Some(12)
    );
    assert_eq!(frame.live_objects(), before);
}
