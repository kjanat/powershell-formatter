use pwsh_runtime::ClrString;
use pwsh_runtime::Error;
use pwsh_runtime::Object;
use pwsh_runtime::SerializationField;
use pwsh_runtime::Session;
use pwsh_runtime::Value;

#[test]
fn cursor_snapshots_trace_visible_values_and_release_cycles() {
    let mut session = Session::default();
    let (parent, child, late, cursor, root) = {
        let mut frame = session.frame();
        let parent = frame.serialization_info("System.Object".into());
        let child = frame.array(Vec::new()).unwrap();
        let late = frame.array(Vec::new()).unwrap();
        let field = |name, value| SerializationField {
            name,
            value,
            declared: "System.Object".into(),
        };
        assert!(
            frame
                .add_field(parent, field("a".into(), Value::Object(child)))
                .unwrap()
        );
        assert!(
            !frame
                .add_field(parent, field(ClrString::Utf16([97].into()), Value::Null))
                .unwrap()
        );
        let cursor = frame.field_cursor(parent).unwrap();
        assert!(
            frame
                .add_field(parent, field("A".into(), Value::Object(late)))
                .unwrap()
        );
        assert!(
            frame
                .add_field(parent, field("self".into(), Value::Object(parent)))
                .unwrap()
        );
        let root = frame.retain(Value::Object(cursor)).unwrap();
        (parent, child, late, cursor, root)
    };
    assert!(matches!(session.inspect(parent), Err(Error::StaleHandle)));
    assert!(matches!(session.inspect(late), Err(Error::StaleHandle)));
    assert!(session.inspect(child).is_ok());
    let retained = {
        let mut frame = session.frame();
        assert!(frame.advance_field(cursor, false).unwrap());
        let entry = frame.current_field(cursor).unwrap();
        let Object::Field(field) = frame.inspect(entry).unwrap() else {
            panic!()
        };
        assert_eq!(field.value, Value::Object(child));
        assert!(!frame.advance_field(cursor, false).unwrap());
        let writable = frame.serialization_info("System.Int32".into());
        assert_eq!(
            frame.add_field(
                writable,
                SerializationField {
                    name: "bad".into(),
                    value: Value::Object(late),
                    declared: "System.Object".into()
                }
            ),
            Err(Error::StaleHandle)
        );
        drop(root);
        frame.retain(Value::Object(entry)).unwrap()
    };
    assert!(matches!(session.inspect(cursor), Err(Error::StaleHandle)));
    assert!(session.inspect(child).is_ok());
    drop(retained);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}
