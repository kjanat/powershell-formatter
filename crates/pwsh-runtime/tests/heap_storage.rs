//! Check projected growth against the storage actually charged to a session.
use pwsh_runtime::Array;
use pwsh_runtime::ClrString;
use pwsh_runtime::HeapUsage;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::SerializationField;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::ViewKind;
use std::rc::Rc;

#[test]
fn arrays_charge_backing_buffer_and_shared_contents_once() {
    let mut session = Session::default();
    let (a, retained) = {
        let mut frame = session.frame();
        let text = Value::String("𝄞".into());
        let mut payload = HeapUsage::default();
        payload.value(&text);
        let items = vec![text; 100];
        let a = frame.typed_array("String", vec![4, 25], items).unwrap();
        let cost = Array::allocation_bytes("String", 2, 100) + payload.bytes();
        assert_eq!(frame.heap_bytes(), cost);
        let b = frame.array(vec![Value::Object(a); 12]).unwrap();
        assert_eq!(
            frame.heap_bytes(),
            cost + Array::allocation_bytes("Object", 1, 12)
        );
        let root = frame.retain(Value::Object(b)).unwrap();
        (a, root)
    };
    let bytes = session.heap_bytes();
    let copy = retained.clone();
    drop(retained);
    session.collect();
    assert_eq!(session.heap_bytes(), bytes);
    assert!(session.inspect(a).is_ok());
    drop(copy);
    session.collect();
    assert_eq!(session.heap_bytes(), 0);
}

#[test]
fn scalar_retention_is_tracked_even_before_a_host_enables_limits() {
    let mut session = Session::default();
    let text: Rc<str> = "三𝄞".into();
    let held = session.frame().retain(Value::String(text.clone())).unwrap();
    let bytes = session.heap_bytes();
    assert!(bytes >= text.len() + 2 * size_of::<usize>());
    let copy = held.clone();
    drop(held);
    assert_eq!(session.heap_bytes(), bytes);
    drop(copy);
    session.collect();
    assert_eq!(session.heap_bytes(), 0);
    let mut usage = HeapUsage::default();
    usage.add_items::<Value>(usize::MAX);
    usage.add_bytes(10);
    assert_eq!(usage.bytes(), usize::MAX);
}

#[test]
fn dictionary_growth_includes_index_promotion_detachment_and_boxes() {
    for order in [Order::Unordered, Order::Ordered] {
        let mut session = Session::default();
        {
            let mut frame = session.frame();
            let h = frame.dictionary(order);
            for i in 0..127 {
                let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
                    panic!()
                };
                let expected = frame.heap_bytes() + d.insertion_heap_growth();
                frame.set_key(h, Value::Int32(i), Value::Object(h)).unwrap();
                assert_eq!(frame.heap_bytes(), expected, "{order:?} {i}");
            }
            if order == Order::Ordered {
                let entries = frame.view(h, ViewKind::Entries).unwrap();
                let range = frame.list_range(entries, 2, 5).unwrap();
                for list in [range, entries, range] {
                    let expected = frame.heap_bytes() + frame.list_box_growth_bytes(list).unwrap();
                    let _ = frame.list_boxes(list).unwrap();
                    assert_eq!(frame.heap_bytes(), expected);
                    assert_eq!(frame.list_box_growth_bytes(list), Ok(0));
                }
                let projected = frame
                    .list_splice_growth_bytes(entries, 127, 0, &[Value::Null])
                    .unwrap();
                let bytes = frame.heap_bytes();
                frame
                    .splice_list(entries, 127, 0, vec![Value::Null])
                    .unwrap();
                assert_eq!(frame.heap_bytes(), bytes + projected);
                let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
                    panic!()
                };
                let expected = frame.heap_bytes() + d.insertion_heap_growth();
                frame
                    .set_key(h, Value::Int32(127), Value::Object(h))
                    .unwrap();
                assert_eq!(frame.heap_bytes(), expected);
            }
        }
        assert_eq!(session.heap_bytes(), 0);
    }
}

#[test]
fn string_vector_and_copy_on_write_field_growth() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let strings = frame.string_collection(vec![]);
    let info = frame.serialization_info("System.Object".into());
    let declared: Rc<str> = "System.String".into();
    for i in 0..64 {
        let key = ClrString::from(format!("item {i}"));
        let Object::StringCollection(items) = frame.inspect(strings).unwrap() else {
            panic!()
        };
        let mut usage = frame.heap_usage();
        usage.clr(&key);
        let growth = HeapUsage::vec_growth::<ClrString>(items.capacity(), i + 1);
        frame.insert_string(strings, i, key.clone()).unwrap();
        assert_eq!(frame.heap_bytes(), usage.bytes() + growth);
        if i % 5 == 1 {
            let _ = frame.field_cursor(info).unwrap();
        }
        let Object::SerializationInfo(fields) = frame.inspect(info).unwrap() else {
            panic!()
        };
        let mut usage = frame.heap_usage();
        usage.value(&Value::Type(declared.clone()));
        let expected = usage.bytes() + fields.field_growth_bytes();
        assert!(
            frame
                .add_field(
                    info,
                    SerializationField {
                        name: key,
                        declared: pwsh_runtime::TypeRef::Named(declared.clone().into()),
                        value: Value::Object(strings)
                    }
                )
                .unwrap()
        );
        assert_eq!(frame.heap_bytes(), expected, "field {i}");
    }
}

#[test]
fn dictionary_clone_includes_hidden_lookup_and_rebuilt_index() {
    for order in [Order::Unordered, Order::Ordered] {
        for object_at in [0, 6, 8, 127] {
            let mut session = Session::default();
            let mut frame = session.frame();
            let h = frame.dictionary(order);
            for i in 0..=35 {
                let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
                    panic!()
                };
                let expected = frame.heap_bytes() + d.clone_heap_bytes();
                let _ = frame.clone_dictionary(h).unwrap();
                assert_eq!(frame.heap_bytes(), expected, "{order:?} {object_at} {i}");
                let key = if i == object_at {
                    Value::Object(h)
                } else {
                    Value::Int32(i)
                };
                frame.set_key(h, key, Value::Object(h)).unwrap();
            }
            if order == Order::Ordered {
                let list = frame.view(h, ViewKind::Entries).unwrap();
                frame.splice_list(list, 0, 36, Vec::new()).unwrap();
                let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
                    panic!()
                };
                assert_eq!(d.lookup_entries().len(), 36);
                let expected = frame.heap_bytes() + d.clone_heap_bytes();
                let _ = frame.clone_dictionary(h).unwrap();
                assert_eq!(frame.heap_bytes(), expected);
            }
        }
    }
}

#[test]
fn ordered_edits_include_persistent_boxes_and_detached_indexes() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(Order::Ordered);
    frame
        .set_key(h, Value::String("A".into()), Value::Int32(1))
        .unwrap();
    let key = Value::String("a".into());
    let mut usage = frame.heap_usage();
    usage.value(&key);
    let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
        panic!()
    };
    usage.add_bytes(d.replacement_heap_growth(frame.key(&key)));
    // Keep the old spelling alive through the later box update.
    let _retained = frame.retain(key.clone()).unwrap();
    frame.set_key(h, key, Value::Int32(2)).unwrap();
    assert_eq!(frame.heap_bytes(), usage.bytes());
    let list = frame.view(h, ViewKind::Entries).unwrap();
    let expected = frame.heap_bytes() + frame.list_item_growth_bytes(list, 0).unwrap();
    assert_eq!(
        frame.heap_bytes() + frame.list_slice_growth_bytes(list, &[0, 0, 0]).unwrap(),
        expected
    );
    let item = frame.list_item(list, 0).unwrap();
    assert_eq!(frame.heap_bytes(), expected);
    assert_eq!(frame.list_item_growth_bytes(list, 0), Ok(0));
    let Value::Object(entry) = item else { panic!() };
    let key = Value::Object(h);
    let expected = frame.heap_bytes() + frame.entry_write_growth(entry, true, &key).unwrap();
    frame.set_entry(entry, true, key).unwrap();
    assert_eq!(frame.heap_bytes(), expected);
    let expected = frame.heap_bytes() + frame.dictionary_index_heap_growth(h, 0, true).unwrap();
    frame.set_key_at(h, 0, Value::Int32(3)).unwrap();
    assert_eq!(frame.heap_bytes(), expected);
}

#[test]
fn ordered_list_splices_include_nonterminal_promotion_and_reverse_edges() {
    for count in [1, 3, 7, 8, 9, 16] {
        for added in [0, 1, 6, 9, 23] {
            for at in [0, count] {
                for boxed in [false, true] {
                    let mut session = Session::default();
                    let mut frame = session.frame();
                    let h = frame.dictionary(Order::Ordered);
                    for i in 0..count {
                        frame
                            .set_key(h, Value::Int32(i as i32), Value::Int32(0))
                            .unwrap();
                    }
                    let list = frame.view(h, ViewKind::Entries).unwrap();
                    let item = if boxed {
                        Value::Object(frame.entry(Value::Object(h), Value::Null).unwrap())
                    } else {
                        Value::Null
                    };
                    let removed = usize::from(at == 0 && added == 0);
                    let items = vec![item; added];
                    let expected = frame.heap_bytes()
                        + frame
                            .list_splice_growth_bytes(list, at, removed, &items)
                            .unwrap();
                    frame.splice_list(list, at, removed, items).unwrap();
                    assert_eq!(
                        frame.heap_bytes(),
                        expected,
                        "{count} {added} at {at} boxed={boxed}"
                    );
                }
            }
        }
    }
}
