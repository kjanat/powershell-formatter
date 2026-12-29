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
