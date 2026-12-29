use pwsh_runtime::ClrString;
use pwsh_runtime::Error;
use pwsh_runtime::Object;
use pwsh_runtime::Session;

#[test]
fn string_collection_versions_advance_only_after_successful_edits() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.string_collection(vec!["first".into()]);
    let initial = frame.string_collection_version(h).unwrap();
    assert_eq!(
        frame.replace_string(h, 1, "bad".to_owned()),
        Err(Error::IndexOutOfBounds)
    );
    assert_eq!(
        frame.insert_string(h, 2, "bad"),
        Err(Error::IndexOutOfBounds)
    );
    assert_eq!(frame.remove_string(h, 1), Err(Error::IndexOutOfBounds));
    assert_eq!(frame.string_collection_version(h), Ok(initial));
    frame
        .replace_string(h, 0, ClrString::Utf16([0xd800].into()))
        .unwrap();
    assert_eq!(frame.string_collection_version(h), Ok(initial + 1));
    frame.insert_string(h, 1, ClrString::Null).unwrap();
    let Object::StringCollection(items) = frame.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(items, &[ClrString::Utf16([0xd800].into()), ClrString::Null]);
    assert_eq!(ClrString::from("a"), ClrString::Utf16([97].into()));
    assert_ne!(ClrString::from(""), ClrString::Null);
    frame.remove_string(h, 0).unwrap();
    frame.clear_strings(h).unwrap();
    assert_eq!(frame.string_collection_version(h), Ok(initial + 4));
}
