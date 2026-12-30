use pwsh_runtime::*;

fn map<'a>(frame: &'a Frame<'_>, h: Handle) -> &'a Dictionary {
    let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
        panic!()
    };
    d
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

#[test]
fn scalar_equivalence_survives_growth_removal_and_reuse() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let date = |kind| Value::DateTime(DateTime::new(100, kind).unwrap());
    let decimal = |n, scale| Value::Decimal(Decimal::new([n, 0, 0], false, scale).unwrap());
    let equivalent = [
        (
            Value::Single(f32::NAN),
            Value::Single(f32::from_bits(0xffc00001)),
        ),
        (
            Value::Double(f64::NAN),
            Value::Double(f64::from_bits(0xfff8000000000001)),
        ),
        (Value::Single(-0.0), Value::Single(0.0)),
        (Value::Double(-0.0), Value::Double(0.0)),
        (decimal(100, 2), decimal(1, 0)),
        (date(DateTimeKind::Utc), date(DateTimeKind::Local)),
        (text("𐐀key"), Value::Utf16("𐐨KEY".encode_utf16().collect())),
        (
            Value::Utf16([65, 0xd801].into()),
            Value::Utf16([97, 0xd801].into()),
        ),
        (Value::Int16(1), Value::Int16(1)),
        (Value::Byte(1), Value::Byte(1)),
    ];
    for order in [Order::Unordered, Order::Ordered] {
        let h = frame.dictionary(order);
        for (i, (key, _)) in equivalent.iter().enumerate() {
            frame
                .set_key(h, key.clone(), Value::Int32(i as i32))
                .unwrap();
        }
        for i in 0..512 {
            frame.set_key(h, Value::Int32(i), Value::Int32(i)).unwrap();
        }
        for i in (0..512).step_by(2) {
            frame.remove_key(h, &Value::Int32(i)).unwrap();
        }
        for (i, (_, probe)) in equivalent.iter().enumerate() {
            assert_eq!(
                map(&frame, h).get_key(frame.key(probe)),
                Some(&Value::Int32(i as i32))
            );
            frame
                .set_key(h, probe.clone(), Value::Boolean(true))
                .unwrap();
        }
        assert_eq!(map(&frame, h).get("𐐨KeY"), Some(&Value::Boolean(true)));
        assert_eq!(map(&frame, h).entries().len(), 256 + equivalent.len());
        let copy = frame.clone_dictionary(h).unwrap();
        frame.clear(h).unwrap();
        frame.set(h, "fresh", Value::Null).unwrap();
        assert_eq!(map(&frame, h).get("𐐀key"), None);
        for (key, probe) in &equivalent {
            assert_eq!(
                map(&frame, copy).get_key(frame.key(key)),
                Some(&Value::Boolean(true))
            );
            frame.remove_key(copy, probe).unwrap();
        }
        for i in (1..512).step_by(2) {
            assert_eq!(
                map(&frame, copy).get_key(frame.key(&Value::Int32(i))),
                Some(&Value::Int32(i))
            );
        }
    }
}

#[test]
fn detached_indices_track_independent_list_and_table_edits() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(Order::Ordered);
    for key in ["a", "b", "c"] {
        frame.set(h, key, Value::Null).unwrap();
    }
    for i in 0..64 {
        frame.set_key(h, Value::Int32(i), Value::Int32(i)).unwrap();
    }
    frame.set(h, "B", Value::Int32(2)).unwrap();
    let list = frame.view(h, ViewKind::Entries).unwrap();
    let extra = frame.entry(text("b"), Value::Int32(42)).unwrap();
    frame
        .splice_list(list, 0, 0, vec![Value::Object(extra)])
        .unwrap();
    // Two equal visible keys. Key assignment replaces the first.
    frame.set(h, "b", Value::Int32(7)).unwrap();
    assert_eq!(map(&frame, h).entries().nth(2).unwrap().1, &Value::Int32(2));
    assert_eq!(map(&frame, h).entries().next().unwrap().1, &Value::Int32(7));
    let Value::Object(boxed) = frame.list_item(list, 2).unwrap() else {
        panic!()
    };
    frame.set_entry(boxed, true, text("renamed")).unwrap();
    assert_eq!(map(&frame, h).get("renamed"), None);
    frame.set_key_at(h, 2, Value::Int32(3)).unwrap();
    frame
        .insert_key(h, 1, text("middle"), Value::Int32(4))
        .unwrap();
    frame.remove_key_at(h, 2).unwrap();
    frame.splice_list(list, 0, 1, vec![]).unwrap();
    assert_eq!(
        frame.set(h, "b", Value::Int32(8)),
        Err(Error::IndexOutOfBounds)
    );
    let copy = frame.clone_dictionary(h).unwrap();
    frame.clear(h).unwrap();
    for i in 0..64 {
        assert_eq!(
            map(&frame, copy).get_key(frame.key(&Value::Int32(i))),
            Some(&Value::Int32(i))
        );
        frame.remove_key(copy, &Value::Int32(i)).unwrap();
    }
    assert_eq!(map(&frame, copy).get("B"), Some(&Value::Int32(8)));
    assert_eq!(
        map(&frame, copy).original_key(frame.key(&text("B"))),
        Some(&text("b"))
    );
    assert_eq!(map(&frame, copy).get("renamed"), Some(&Value::Int32(3)));
    assert_eq!(
        map(&frame, copy)
            .entries()
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>(),
        [text("middle"), text("renamed"), text("c")]
    );
    frame.remove(copy, "RENAMED").unwrap();
    assert_eq!(map(&frame, copy).get("renamed"), None);
    assert_eq!(map(&frame, copy).get("MIDDLE"), Some(&Value::Int32(4)));
}

#[test]
fn identity_and_mutable_box_candidates_survive_collisions_and_gc() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(Order::Unordered);
    let mut keys = Vec::new();
    for i in 0..128 {
        let identity = Value::Object(frame.array(vec![]).unwrap());
        let boxed = Value::Object(frame.entry(Value::Int32(i), Value::Null).unwrap());
        frame.set_key(h, identity.clone(), Value::Int32(i)).unwrap();
        frame.set_key(h, boxed.clone(), Value::Int32(i)).unwrap();
        keys.push((identity, boxed));
    }
    let cycle = frame.entry(text("loop"), Value::Null).unwrap();
    let outer = frame.entry(text("outer"), Value::Object(cycle)).unwrap();
    frame
        .set_key(h, Value::Object(outer), Value::Int32(900))
        .unwrap();
    frame.set_entry(cycle, false, Value::Object(cycle)).unwrap();
    frame.collect(&[Value::Object(h)]).unwrap();
    let nested = frame.entry(text("loop"), Value::Null).unwrap();
    frame
        .set_entry(nested, false, Value::Object(nested))
        .unwrap();
    let query = Value::Object(frame.entry(text("outer"), Value::Object(nested)).unwrap());
    assert_eq!(
        map(&frame, h).get_key(frame.key(&query)),
        Some(&Value::Int32(900))
    );
    frame.remove_key(h, &query).unwrap();
    for (i, (identity, boxed)) in keys.iter().enumerate() {
        let probe = frame.copy_entry(boxed.clone()).unwrap();
        assert_eq!(
            map(&frame, h).get_key(frame.key(&probe)),
            Some(&Value::Int32(i as i32))
        );
        frame.remove_key(h, &probe).unwrap();
        assert_eq!(
            map(&frame, h).get_key(frame.key(identity)),
            Some(&Value::Int32(i as i32))
        );
    }
    frame.clear(h).unwrap();
    frame.collect(&[Value::Object(h)]).unwrap();
    assert_eq!(frame.live_objects(), 1);
}

#[test]
fn context_keys_compare_state_and_payload_reference_in_both_representations() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let dictionary = frame.dictionary(Order::Ordered);
    use pwsh_runtime::enums::StreamingContextStates;
    let flags = StreamingContextStates::CROSS_PROCESS | StreamingContextStates::FILE;
    let inline = Value::StreamingContext(flags);
    let boxed = Value::Object(frame.streaming_context(flags, Value::Null).unwrap());
    assert!(frame.equals(&inline, &boxed));
    frame
        .set_key(dictionary, inline.clone(), Value::Int32(1))
        .unwrap();
    for i in 0..32 {
        frame
            .set_key(dictionary, Value::Int32(i), Value::Null)
            .unwrap();
    }
    assert_eq!(
        map(&frame, dictionary).get_key(frame.key(&boxed)),
        Some(&Value::Int32(1))
    );
    frame.set_key(dictionary, boxed, Value::Int32(2)).unwrap();
    assert_eq!(
        map(&frame, dictionary).get_key(frame.key(&inline)),
        Some(&Value::Int32(2))
    );
    let payload = Value::Object(frame.entry(Value::Int32(1), Value::Int32(2)).unwrap());
    let other = Value::Object(frame.entry(Value::Int32(1), Value::Int32(2)).unwrap());
    assert!(frame.equals(&payload, &other));
    let mut context = |state, data| {
        Value::Object(
            frame
                .streaming_context(StreamingContextStates::try_from(state).unwrap(), data)
                .unwrap(),
        )
    };
    let a = context(5, payload.clone());
    let alias = context(5, payload.clone());
    let distinct = context(5, other);
    let state = context(4, payload);
    let text_data = text("hello");
    let s = context(5, text_data.clone());
    let same = context(5, text_data);
    let different = context(5, text("hello"));
    let number = context(5, Value::Int32(1));
    let separate = context(5, Value::Int32(1));
    assert_ne!(a, alias);
    assert!(frame.equals(&a, &alias));
    assert!(!frame.equals(&a, &distinct));
    assert!(!frame.equals(&a, &state));
    assert!(frame.equals(&s, &same));
    assert!(!frame.equals(&s, &different));
    assert!(!frame.equals(&number, &separate));
    let x = Value::Object(frame.entry(text("key"), a.clone()).unwrap());
    let y = Value::Object(frame.entry(text("key"), alias.clone()).unwrap());
    assert!(frame.equals(&x, &y));
    frame.set_key(dictionary, a, Value::Boolean(true)).unwrap();
    frame
        .set_key(dictionary, distinct, Value::Boolean(false))
        .unwrap();
    frame
        .collect(&[Value::Object(dictionary), alias.clone()])
        .unwrap();
    assert_eq!(
        map(&frame, dictionary).get_key(frame.key(&alias)),
        Some(&Value::Boolean(true))
    );
    frame.remove_key(dictionary, &alias).unwrap();
    assert!(map(&frame, dictionary).get_key(frame.key(&alias)).is_none());
}

#[test]
fn boxed_key_hash_is_frozen_until_reinsertion_but_probe_uses_current_fields() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let key = frame.entry(text("A"), Value::Int32(1)).unwrap();
    let probe = Value::Object(key);
    let lookup = |frame: &Frame<'_>, h| map(frame, h).get_key(frame.key(&probe)).cloned();
    let h = frame.dictionary(Order::Unordered);
    frame.set_key(h, probe.clone(), Value::Int32(1)).unwrap();
    frame.set_entry(key, false, Value::Int32(2)).unwrap();
    assert_eq!(lookup(&frame, h), Some(Value::Int32(1)));
    frame.set_entry(key, true, text("a")).unwrap();
    assert_eq!(lookup(&frame, h), None);
    let copy = frame.clone_dictionary(h).unwrap();
    assert_eq!(lookup(&frame, copy), Some(Value::Int32(1)));
    frame.set_entry(key, true, text("A")).unwrap();
    assert_eq!(lookup(&frame, h), Some(Value::Int32(1)));
    assert_eq!(lookup(&frame, copy), None);
    let ordered = frame.dictionary(Order::Ordered);
    frame
        .set_key(ordered, probe.clone(), Value::Int32(1))
        .unwrap();
    frame.set_entry(key, true, text("other")).unwrap();
    frame.set_key_at(ordered, 0, Value::Int32(4)).unwrap();
    assert_eq!(lookup(&frame, ordered), Some(Value::Int32(4)));
    frame.remove_key(ordered, &probe).unwrap();
    assert_eq!(map(&frame, ordered).entries().len(), 0);
    frame.set_entry(key, true, text("A")).unwrap();
    assert_eq!(lookup(&frame, ordered), Some(Value::Int32(1)));
}

#[test]
fn nested_first_fields_hash_iteratively_and_terminate_on_cycles() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let dictionary = frame.dictionary(Order::Unordered);
    let nested = |frame: &mut Frame<'_>| {
        let mut v = text("leaf");
        for _ in 0..8192 {
            v = Value::Object(frame.entry(v, Value::Null).unwrap());
        }
        v
    };
    let a = nested(&mut frame);
    let b = nested(&mut frame);
    frame.set_key(dictionary, a, Value::Int32(1)).unwrap();
    assert_eq!(
        map(&frame, dictionary).get_key(frame.key(&b)),
        Some(&Value::Int32(1))
    );
    let cycle = |frame: &mut Frame<'_>| {
        let h = frame.entry(Value::Null, Value::Null).unwrap();
        frame.set_entry(h, true, Value::Object(h)).unwrap();
        Value::Object(h)
    };
    let a = cycle(&mut frame);
    let b = cycle(&mut frame);
    frame.set_key(dictionary, a, Value::Int32(2)).unwrap();
    assert_eq!(
        map(&frame, dictionary).get_key(frame.key(&b)),
        Some(&Value::Int32(2))
    );
}
