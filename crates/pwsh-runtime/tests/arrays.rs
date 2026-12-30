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
