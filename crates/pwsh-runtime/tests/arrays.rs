use pwsh_runtime::Decimal;
use pwsh_runtime::Error;
use pwsh_runtime::Object;
use pwsh_runtime::Session;
use pwsh_runtime::Value;

#[test]
fn validate_shape_and_types_before_installing_edges() {
    let mut session = Session::default();
    let mut frame = session.frame();
    for dims in [
        vec![],
        vec![0; 33],
        vec![usize::MAX, 2],
        vec![0, i32::MAX as usize],
        vec![1, 2],
    ] {
        assert_eq!(
            frame.typed_array("Int32", dims, vec![]),
            Err(Error::InvalidArrayShape)
        );
    }
    assert_eq!(
        frame.typed_array("BadType[]", vec![0], vec![]),
        Err(Error::InvalidElementType)
    );
    assert_eq!(
        frame.typed_array("Int32", vec![1], vec![Value::Null]),
        Err(Error::InvalidElementType)
    );
    assert_eq!(frame.live_objects(), 0);

    let grid = frame
        .typed_array("Int32", vec![3, 2, 4], vec![Value::Int32(1); 24])
        .unwrap();
    assert_eq!(
        frame.replace(grid, 11, Value::Int64(2)),
        Err(Error::InvalidElementType)
    );
    let Object::Array(array) = frame.inspect(grid).unwrap() else {
        panic!()
    };
    assert!(array.has_type("Int32[,,]"));
    assert_eq!(array[11], Value::Int32(1));
    assert_eq!(array.offset(&[1, 0, 3]), Some(11));
    assert_eq!(array.offset(&[-2, -2, -1]), Some(11));
    assert_eq!(array.offset(&[-2, -2, -5]), None);
    assert_eq!(array.offset(&[i32::MIN, 0, 0]), None);
    assert_eq!(array.offset(&[0, 0]), None);
}

#[test]
fn typed_array_edges_keep_empty_rectangles_alive() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let grid = frame.typed_array("Byte", vec![4, 0], vec![]).unwrap();
    let vector = frame.typed_array("Byte", vec![0], vec![]).unwrap();
    let holder = frame
        .typed_array("Byte[,]", vec![2], vec![Value::Object(grid), Value::Null])
        .unwrap();
    assert_eq!(
        frame.replace(holder, 1, Value::Object(vector)),
        Err(Error::InvalidElementType)
    );
    frame.collect(&[Value::Object(holder)]).unwrap();
    assert!(matches!(frame.inspect(vector), Err(Error::StaleHandle)));
    let Object::Array(grid_values) = frame.inspect(grid).unwrap() else {
        panic!()
    };
    assert_eq!(grid_values.dimensions(), &[4, 0]);
    assert!(grid_values.is_empty());
    assert_eq!(grid_values.offset(&[0, 0]), None);
    frame.replace(holder, 0, Value::Null).unwrap();
    frame.collect(&[Value::Object(holder)]).unwrap();
    assert!(matches!(frame.inspect(grid), Err(Error::StaleHandle)));
}

#[test]
fn decimal_display_preserves_scale_and_all_coefficient_words() {
    assert_eq!(
        Decimal::new([u32::MAX; 3], true, 28).unwrap().to_string(),
        "-7.9228162514264337593543950335"
    );
    assert_eq!(
        Decimal::new([10, 0, 0], false, 4).unwrap().to_string(),
        "0.0010"
    );
    assert_eq!(Decimal::new([0; 3], true, 1).unwrap().to_string(), "0.0");
}

#[test]
fn covariant_reflection_arrays_retain_their_original_write_constraint() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let methods = frame
        .typed_array("Reflection.MethodInfo", vec![1], vec![Value::Null])
        .unwrap();
    let holder = frame
        .typed_array(
            "Reflection.MemberInfo[]",
            vec![1],
            vec![Value::Object(methods)],
        )
        .unwrap();
    let Object::Array(array) = frame.inspect(methods).unwrap() else {
        panic!()
    };
    assert!(array.assignable_to("Reflection.MemberInfo[]"));
    assert!(array.assignable_to("Reflection.MethodBase[]"));
    assert!(!array.assignable_to("Reflection.PropertyInfo[]"));
    assert!(!array.assignable_to("Reflection.MemberInfo[,]"));
    assert_eq!(
        frame.replace(methods, 0, Value::Type("System.Int32".into())),
        Err(Error::InvalidElementType)
    );
    let types = frame
        .typed_array(
            "Reflection.TypeInfo",
            vec![1],
            vec![Value::Type("System.Int32".into())],
        )
        .unwrap();
    let Object::Array(array) = frame.inspect(types).unwrap() else {
        panic!()
    };
    assert!(array.assignable_to("Type[]"));
    assert!(array.assignable_to("Reflection.MemberInfo[]"));
    frame.replace(holder, 0, Value::Object(types)).unwrap();
    let members = frame
        .typed_array("Reflection.MemberInfo", vec![0], vec![])
        .unwrap();
    assert_eq!(
        frame.typed_array(
            "Reflection.MethodInfo[]",
            vec![1],
            vec![Value::Object(members)]
        ),
        Err(Error::InvalidElementType)
    );
    let Object::Array(array) = frame.inspect(holder).unwrap() else {
        panic!()
    };
    assert!(array.assignable_to("Object[][]"));
    assert!(!array.assignable_to("Reflection.MethodInfo[][]"));
}

#[test]
fn signature_elements_require_closed_types_and_reject_foreign_handles_before_dispatch() {
    use pwsh_runtime::SignatureElement;
    use pwsh_runtime::static_types::Int32;
    use pwsh_runtime::static_types::List;
    use pwsh_runtime::static_types::ListDefinition;
    use pwsh_runtime::static_types::Nullable;
    use pwsh_runtime::static_types::Span;
    assert!(matches!(
        SignatureElement::new(List::<ListDefinition>::signature(), |_, _, _| true),
        Err(Error::InvalidElementType)
    ));
    assert!(matches!(
        SignatureElement::new(Span::<Int32>::signature(), |_, _, _| true),
        Err(Error::InvalidElementType)
    ));
    let element = SignatureElement::new(Nullable::<Int32>::signature(), |_, value, _| {
        matches!(value, Value::Int32(_))
    })
    .unwrap();
    let mut session = Session::default();
    let mut frame = session.frame();
    let array = frame.signature_array(element, vec![Value::Null]).unwrap();
    frame.replace(array, 0, Value::Int32(1)).unwrap();
    assert_eq!(
        frame.replace(array, 0, Value::Int64(2)),
        Err(Error::InvalidElementType)
    );
    let element = SignatureElement::new(List::<Int32>::signature(), |_, _, _| {
        panic!("called with a foreign handle")
    })
    .unwrap();
    let mut other = Session::default();
    let mut other_frame = other.frame();
    let foreign = other_frame.array(vec![]).unwrap();
    assert_eq!(
        frame.signature_array(element, vec![Value::Object(foreign)]),
        Err(Error::StaleHandle)
    );
}

#[test]
fn shared_prefixes_keep_rank_and_store_checks() {
    use pwsh_runtime::HeapUsage;
    use pwsh_runtime::NamedElement;
    let mut session = Session::default();
    let mut frame = session.frame();
    let name = NamedElement::new("Byte[,][]").unwrap();
    let (row, rank) = name.peel().unwrap();
    assert_eq!(rank, 1);
    assert_eq!(row.as_str(), "Byte[,]");
    let (byte, rank) = row.peel().unwrap();
    assert_eq!(rank, 2);
    assert_eq!(byte.as_str(), "Byte");
    assert!(byte.peel().is_none());
    let max_rank = format!("Int32[{}]", ",".repeat(31));
    assert_eq!(NamedElement::new(&max_rank).unwrap().peel().unwrap().1, 32);
    assert!(NamedElement::new("SerializableAttribute[]").is_ok());
    for name in [
        "NoSuchAttribute[]",
        "0!^Attribute",
        "[]",
        "Int32[*]",
        "Int32[bogus]",
        "Byte[x]",
        "Byte[,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,]",
        "Byte[",
        "]",
        "BadType[]",
    ] {
        assert!(matches!(
            NamedElement::new(name),
            Err(Error::InvalidElementType)
        ));
        assert_eq!(
            frame.typed_array(name, vec![0], vec![]),
            Err(Error::InvalidElementType)
        );
    }
    let mut usage = HeapUsage::default();
    let grid = frame
        .named_array(byte.clone(), vec![1, 1], vec![Value::Byte(4)])
        .unwrap();
    let vector = frame
        .named_array(byte.clone(), vec![1], vec![Value::Byte(2)])
        .unwrap();
    let holder = frame
        .named_array(row.clone(), vec![1], vec![Value::Object(grid)])
        .unwrap();
    assert_eq!(
        frame.replace(holder, 0, Value::Object(vector)),
        Err(Error::InvalidElementType)
    );
    assert_eq!(
        frame.replace(grid, 0, Value::Int32(2)),
        Err(Error::InvalidElementType)
    );
    assert_eq!(
        frame.named_array(row.clone(), vec![1], vec![Value::Object(vector)]),
        Err(Error::InvalidElementType)
    );
    byte.project_arrays(&mut usage, 2, 1, 1);
    byte.project_arrays(&mut usage, 1, 1, 1);
    row.project_arrays(&mut usage, 1, 1, 1);
    assert_eq!(frame.heap_bytes(), usage.bytes());
}

#[test]
fn retained_inner_array_keeps_the_shared_spelling_charged_once() {
    use pwsh_runtime::Array;
    use pwsh_runtime::NamedElement;
    let name = format!("Int32{}", "[]".repeat(4095));
    let mut session = Session::default();
    let (parent, leaf) = {
        let mut frame = session.frame();
        let outer = NamedElement::new(&name).unwrap();
        let mut inner = outer.clone();
        while let Some((child, _)) = inner.peel() {
            inner = child;
        }
        let leaf = frame
            .named_array(inner, vec![1], vec![Value::Int32(42)])
            .unwrap();
        let parent = frame
            .named_array(outer, vec![1], vec![Value::Null])
            .unwrap();
        (
            frame.retain(Value::Object(parent)).unwrap(),
            frame.retain(Value::Object(leaf)).unwrap(),
        )
    };
    session.collect();
    let both = session.heap_bytes();
    drop(parent);
    session.collect();
    let one = Array::allocation_bytes(&name, 1, 1);
    assert_eq!(session.heap_bytes(), one);
    assert!(both > one && both < 2 * one);
    drop(leaf);
    session.collect();
    assert_eq!(session.heap_bytes(), 0);
}

#[test]
fn deep_array_covariance_checks_inner_ranks_and_leaf_storage() {
    let suffix = "[]".repeat(32_768);
    let mut session = Session::default();
    let mut frame = session.frame();
    let handle = frame
        .typed_array(&format!("Int32[,]{suffix}"), vec![0], vec![])
        .unwrap();
    let Object::Array(array) = frame.inspect(handle).unwrap() else {
        panic!()
    };
    assert!(array.assignable_to(&format!("Int32[,]{suffix}[]")));
    assert!(array.assignable_to(&format!("UInt32[,]{suffix}[]")));
    assert!(!array.assignable_to(&format!("Int32[]{suffix}[]")));
    assert!(!array.assignable_to(&format!("Single[,]{suffix}[]")));
}
