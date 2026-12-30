//! PowerShell 7.7.1 uses OrdinalIgnoreCase for both literal forms and a null
//! comparer for the parameterless Hashtable and OrderedDictionary constructors.
use pwsh_runtime::Dictionary;
use pwsh_runtime::DictionaryComparer;
use pwsh_runtime::Error;
use pwsh_runtime::Frame;
use pwsh_runtime::Handle;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::ViewKind;

fn dictionary<'a>(frame: &'a Frame<'_>, h: Handle) -> &'a Dictionary {
    let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
        panic!()
    };
    d
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

fn raw(s: &str) -> Value {
    Value::Utf16(s.encode_utf16().collect())
}

fn populate(frame: &mut Frame<'_>, h: Handle) {
    for i in 0..40 {
        frame.set_key(h, Value::Int32(i), Value::Int32(i)).unwrap();
    }
}

#[test]
fn one_comparer_controls_linear_indexed_and_cloned_keys() {
    use DictionaryComparer::*;
    for order in [Order::Ordered, Order::Unordered] {
        let mut session = Session::default();
        let mut frame = session.frame();
        let literal = frame.dictionary(order);
        assert_eq!(dictionary(&frame, literal).comparer(), &OrdinalIgnoreCase);
        for comparer in [Default, Ordinal, OrdinalIgnoreCase] {
            let insensitive = comparer == OrdinalIgnoreCase;
            let h = frame.dictionary_with_comparer(order, comparer.clone());
            let exact = Value::Utf16([0xd800, 65].into());
            let folded = Value::Utf16([0xd800, 97].into());
            frame.set(h, "Alpha", Value::Int32(1)).unwrap();
            frame.set_key(h, raw("𐐀Σ"), Value::Int32(2)).unwrap();
            frame.set_key(h, exact.clone(), Value::Int32(3)).unwrap();
            let check = |f: &Frame<'_>, h| {
                let map = dictionary(f, h);
                assert_eq!(map.comparer(), &comparer);
                assert_eq!(map.get("Alpha"), Some(&Value::Int32(1)));
                assert_eq!(map.get("𐐀Σ"), Some(&Value::Int32(2)));
                assert_eq!(map.get("ALPHA").is_some(), insensitive);
                assert_eq!(map.get("𐐨ς").is_some(), insensitive);
                for (stored, equivalent, probe) in [
                    (text("Alpha"), raw("Alpha"), raw("alpha")),
                    (raw("𐐀Σ"), text("𐐀Σ"), text("𐐨ς")),
                    (exact.clone(), exact.clone(), folded.clone()),
                ] {
                    assert!(map.get_key(f.key(&equivalent)).is_some());
                    assert_eq!(map.matches_key(f.key(&probe), &stored), insensitive);
                    assert_eq!(map.get_key(f.key(&probe)).is_some(), insensitive);
                    assert_eq!(map.original_key(f.key(&equivalent)), Some(&stored));
                }
                assert_eq!(map.get("�A"), None);
            };
            check(&frame, h);
            populate(&mut frame, h);
            check(&frame, h);
            let copy = frame.clone_dictionary(h).unwrap();
            frame.clear(h).unwrap();
            check(&frame, copy);
            frame.set(h, "Reused", Value::Boolean(true)).unwrap();
            assert_eq!(dictionary(&frame, h).get("reused").is_some(), insensitive);
            frame.remove(copy, "ALPHA").unwrap();
            assert_eq!(dictionary(&frame, copy).get("Alpha").is_none(), insensitive);
            frame.set(copy, "alpha", Value::Int32(7)).unwrap();
            assert_eq!(
                dictionary(&frame, copy).get("alpha"),
                Some(&Value::Int32(7))
            );
            assert_eq!(
                dictionary(&frame, copy).entries().len(),
                if insensitive { 43 } else { 44 }
            );
        }
    }
}

#[test]
fn ordinal_comparisons_keep_distinct_keys_and_case_sensitive_entry_fields() {
    let mut session = Session::default();
    let mut frame = session.frame();
    for order in [Order::Ordered, Order::Unordered] {
        let h = frame.dictionary(order);
        for (left, right) in [
            ("S", "ſ"),
            ("I", "ı"),
            ("I", "İ"),
            ("K", "K"),
            ("ß", "ẞ"),
            ("ö", "o\u{308}"),
            ("Å", "Å"),
        ] {
            frame.set(h, left, Value::Boolean(true)).unwrap();
            assert_eq!(dictionary(&frame, h).get(right), None);
            assert_eq!(dictionary(&frame, h).get_key(frame.key(&raw(right))), None);
        }
        // A boxed key forces early promotion. Its field is compared by
        // CLR equality, independent of the enclosing dictionary comparer.
        let key = |f: &mut Frame<'_>, s| Value::Object(f.entry(s, Value::Null).unwrap());
        let original = key(&mut frame, text("MiXeD"));
        let exact = key(&mut frame, raw("MiXeD"));
        let changed = key(&mut frame, text("mixed"));
        frame.set_key(h, original, Value::Int32(1)).unwrap();
        assert_eq!(
            dictionary(&frame, h).get_key(frame.key(&exact)),
            Some(&Value::Int32(1))
        );
        assert_eq!(dictionary(&frame, h).get_key(frame.key(&changed)), None);
        assert_eq!(dictionary(&frame, h).get("s"), Some(&Value::Boolean(true)));
        assert_eq!(dictionary(&frame, h).get("ſ"), None);
    }
}

#[test]
fn a_shared_entry_mutation_reindexes_each_detached_store_with_its_own_comparer() {
    use DictionaryComparer::*;
    let mut session = Session::default();
    let mut frame = session.frame();
    let shared = frame.entry(text("initial"), Value::Int32(-1)).unwrap();
    let mut owners = Vec::new();
    for comparer in [OrdinalIgnoreCase, Default, Ordinal] {
        let h = frame.dictionary_with_comparer(Order::Ordered, comparer.clone());
        frame.set(h, "MiXeD", Value::Int32(1)).unwrap();
        populate(&mut frame, h);
        let alias = frame.read_only(h).unwrap();
        let entries = frame.view(h, ViewKind::Entries).unwrap();
        frame
            .splice_list(entries, 0, 0, vec![Value::Object(shared)])
            .unwrap();
        owners.push((comparer, h, alias));
    }
    frame
        .collect(
            &owners
                .iter()
                .map(|(_, _, h)| Value::Object(*h))
                .collect::<Vec<_>>(),
        )
        .unwrap();
    frame.set_entry(shared, true, raw("MiXeD")).unwrap();
    for (comparer, h, alias) in owners {
        // Both visible entries now compare equal. Replace the first one.
        let spelling = if comparer == OrdinalIgnoreCase {
            "mixed"
        } else {
            "MiXeD"
        };
        frame.set(h, spelling, Value::Int32(7)).unwrap();
        let copy = frame.clone_dictionary(h).unwrap();
        for store in [alias, copy] {
            let d = dictionary(&frame, store);
            assert_eq!(d.comparer(), &comparer);
            assert_eq!(
                d.entries().next().unwrap(),
                (&text(spelling), &Value::Int32(7))
            );
            assert_eq!(d.entries().nth(1).unwrap().1, &Value::Int32(1));
            assert_eq!(
                d.original_key(frame.key(&text(spelling))),
                Some(&text("MiXeD"))
            );
            assert_eq!(d.get("MiXeD"), Some(&Value::Int32(7)));
            assert_eq!(d.get("MIXED").is_some(), comparer == OrdinalIgnoreCase);
        }
        assert_eq!(
            frame.set(alias, spelling, Value::Null),
            Err(Error::ReadOnly)
        );
        let inserted = frame.insert_key(copy, 0, text("MIXED"), Value::Int32(9));
        if comparer == OrdinalIgnoreCase {
            assert_eq!(inserted, Err(Error::InvalidElementType));
        } else {
            inserted.unwrap();
            assert_eq!(
                dictionary(&frame, copy).get("MIXED"),
                Some(&Value::Int32(9))
            );
        }
    }
}

#[test]
fn retained_literal_keeps_ordinal_identity_across_culture_changes_and_promotion() {
    let mut session = Session::default();
    for order in [Order::Ordered, Order::Unordered] {
        session.set_culture("en-US");
        let root = session.with_culture(|s| {
            let mut frame = s.frame();
            let h = frame.dictionary(order);
            frame.set(h, "i", Value::Int32(1)).unwrap();
            frame.set(h, "\u{1c89}", Value::Int32(2)).unwrap();
            frame.retain(Value::Object(h)).unwrap()
        });
        session.set_culture("tr-TR");
        session.with_culture(|s| {
            let Value::Object(h) = *root.value() else {
                panic!()
            };
            let mut frame = s.frame();
            populate(&mut frame, h);
            for store in [h, frame.clone_dictionary(h).unwrap()] {
                let map = dictionary(&frame, store);
                assert_eq!(map.get("I"), Some(&Value::Int32(1)));
                assert_eq!(map.get("İ"), None);
                assert_eq!(map.get("ı"), None);
                // U+1C89/U+1C8A became a case pair in Unicode 16 (ICU 76).
                if let Some([major, ..]) = pwsh_runtime::icu_version() {
                    assert_eq!(map.get("\u{1c8a}").is_some(), major >= 76);
                    assert_eq!(
                        map.get_key(frame.key(&raw("\u{1c8a}"))).is_some(),
                        major >= 76
                    );
                }
            }
        });
    }
}

#[test]
fn culture_aware_stores_freeze_the_comparer_and_share_it_with_detached_indexes() {
    use pwsh_runtime::StringComparer;
    use pwsh_runtime::enums::StringComparison::*;
    let mut session = Session::default();
    for mode in [
        CurrentCulture,
        CurrentCultureIgnoreCase,
        InvariantCulture,
        InvariantCultureIgnoreCase,
    ] {
        session.set_culture("tr-TR");
        let captured = session.with_culture(|_| StringComparer::new(mode));
        session.set_culture("en-US");
        session.with_culture(|s| {
            let mut frame = s.frame();
            for order in [Order::Ordered, Order::Unordered] {
                let comparer = DictionaryComparer::new(captured.clone()).unwrap();
                let h = frame.dictionary_with_comparer(order, comparer);
                frame.set(h, "I", Value::Int32(1)).unwrap();
                frame.set_key(h, raw("ö"), Value::Int32(2)).unwrap();
                frame.set(h, "A", Value::Int32(3)).unwrap();
                let check = |f: &Frame<'_>, h| {
                    let d = dictionary(f, h);
                    assert_eq!(d.comparer().string_comparer().as_ref(), Some(&captured));
                    for (name, present) in [
                        ("ı", mode == CurrentCultureIgnoreCase),
                        ("i", mode == InvariantCultureIgnoreCase),
                        ("o\u{308}", true),
                        ("Ö", mode.ignore_case()),
                        ("Ａ", false),
                        ("A\0", true),
                    ] {
                        assert_eq!(d.get(name).is_some(), present, "{mode:?} {name:?}");
                        assert_eq!(
                            d.get_key(f.key(&raw(name))).is_some(),
                            present,
                            "{mode:?} {name:?}"
                        );
                    }
                };
                check(&frame, h);
                populate(&mut frame, h);
                check(&frame, h);
                // Same collation, different spelling. Ordered dictionaries
                // now keep a separate backing table with the original key.
                frame.set(h, "o\u{308}", Value::Int32(8)).unwrap();
                check(&frame, h);
                assert_eq!(
                    dictionary(&frame, h).original_key(frame.key(&text("o\u{308}"))),
                    Some(&raw("ö"))
                );
                if order == Order::Ordered {
                    let alias = frame.read_only(h).unwrap();
                    check(&frame, alias);
                }
                let copy = frame.clone_dictionary(h).unwrap();
                check(&frame, copy);
                assert_eq!(dictionary(&frame, copy).get("ö"), Some(&Value::Int32(8)));
                frame.remove(copy, "o\u{308}").unwrap();
                assert_eq!(dictionary(&frame, copy).get("ö"), None);
                assert_eq!(dictionary(&frame, h).get("ö"), Some(&Value::Int32(8)));
            }
        });
    }
}
