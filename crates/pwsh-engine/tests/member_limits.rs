use pwsh_engine::Error;
use pwsh_engine::Resource;
use pwsh_runtime::ExecutionLimits;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn evaluate(source: &str, limits: ExecutionLimits) -> Result<Vec<Value>, Error> {
    let mut session = Session::default();
    session.set_execution_limits(limits);
    let mut values = Vec::new();
    let flow = pwsh_engine::run(&mut session, source, |record| {
        values.push(record.value().clone());
        Continue(())
    })?;
    assert_eq!(flow, Continue(()));
    Ok(values)
}

fn strings(limit: usize) -> ExecutionLimits {
    ExecutionLimits {
        string_units: Some(limit),
        ..Default::default()
    }
}

fn collections(limit: usize) -> ExecutionLimits {
    ExecutionLimits {
        collection_items: Some(limit),
        ..Default::default()
    }
}

fn limited(source: &str, limits: ExecutionLimits, expected: Resource, bound: u64) {
    match evaluate(source, limits) {
        Err(Error::ResourceLimit {
            resource,
            limit,
            span,
        }) => {
            assert_eq!(resource, expected, "{source}");
            assert_eq!(limit, bound, "{source}");
            assert!(!span.text(source).is_empty(), "{source}");
        }
        other => panic!("{source}: expected resource limit, got {other:?}"),
    }
}

#[test]
fn string_edits_include_the_trailing_text_and_count_utf16_units() {
    for source in [
        "'a'.PadLeft(6)",
        "'a'.PadRight(6)",
        "'x😀'.Insert(1,'😀!')",
        "'axb'.Replace('x','1234')",
        r#""a`nb".ReplaceLineEndings('1234')"#,
        "(-1).ToString('D5')",
    ] {
        limited(source, strings(5), Resource::StringUnits, 5);
        let result = evaluate(source, strings(6)).unwrap();
        assert!(
            matches!(result.as_slice(), [Value::String(s)] if s.encode_utf16().count() == 6),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn numeric_precision_only_counts_digits_that_are_generated() {
    for source in [
        "(1).ToString('F10')",
        "(1.0).ToString('E10')",
        "(1).ToString('D10')",
    ] {
        limited(source, strings(8), Resource::StringUnits, 8);
    }
    assert_eq!(
        evaluate("(1).ToString('G1234567')", strings(8)).unwrap(),
        [Value::String("1".into())]
    );
}

#[test]
fn reflection_preserves_resource_errors() {
    for source in [
        "[string].InvokeMember('','CreateInstance',$null,$null,@([char]'x',17))",
        "[string].InvokeMember('Concat','InvokeMethod',$null,$null,@('abcdefgh','abcdefgh','a'))",
        "[string].InvokeMember('Join','InvokeMethod',$null,$null,@('-','abcdefgh','abcdefgh'))",
    ] {
        limited(source, strings(16), Resource::StringUnits, 16);
        assert!(
            matches!(evaluate(source, strings(17)).unwrap().as_slice(), [Value::String(s)] if s.len()==17)
        );
    }
    limited(
        "[int].GetMethods().Count",
        collections(2),
        Resource::CollectionItems,
        2,
    );
}

#[test]
fn character_array_bindings_count_utf16_elements_and_variadic_arguments() {
    for (source, n) in [
        ("'abc'.IndexOfAny('bc')", 2),
        ("'abc'.LastIndexOfAny('ab',2,3)", 2),
        ("'abc'.IndexOfAny.Invoke('😀')", 2),
        ("'abc'.Trim('ab')", 2),
        ("'abc'.Trim([char]97,[char]98)", 2),
        ("'abc'.Split([char]120,[char]121,[char]122,[char]119)", 4),
    ] {
        limited(
            source,
            collections(n - 1),
            Resource::CollectionItems,
            (n - 1) as u64,
        );
        evaluate(source, collections(n)).unwrap();
    }
    limited(
        "'abc'.IndexOfAny(97)",
        collections(0),
        Resource::CollectionItems,
        0,
    );
    assert_eq!(
        evaluate(
            "'abc'.IndexOfAny(''); 'abc'.Contains([char]97); 'abc'.Trim([char]97)",
            collections(0),
        )
        .unwrap(),
        [
            Value::Int32(-1),
            Value::Boolean(true),
            Value::String("bc".into())
        ]
    );
}

#[test]
fn split_counts_only_returned_fields_including_the_final_one() {
    limited(
        "'ab,c,d'.Split(',')",
        collections(2),
        Resource::CollectionItems,
        2,
    );
    limited(
        "'ab😀'.ToCharArray()",
        collections(3),
        Resource::CollectionItems,
        3,
    );
    assert_eq!(
        evaluate(
            "'a,,b'.Split(',', [StringSplitOptions]::RemoveEmptyEntries)",
            collections(2)
        )
        .unwrap(),
        [Value::String("a".into()), Value::String("b".into())]
    );
}

#[test]
fn mutators_check_the_backing_store_and_allow_replacement() {
    for source in [
        "$h=@{a=1;b=2}; $h.Add('c',3)",
        "$h=@{a=1;b=2}; $h.set_Item('c',3)",
        "$h=[ordered]@{a=1;b=2}; $h.Insert(1,'c',3)",
        "$s='a'.ToUpper.OverloadDefinitions; $s.Add('abc')",
        "$s='a'.ToUpper.OverloadDefinitions; $s.Insert(1,'abc')",
        "$h=[ordered]@{a=1;b=2}; $h.Keys.SyncRoot.Add(3)",
        "$h=[ordered]@{a=1;b=2}; $h.Keys.SyncRoot.GetRange(0,1).Add(3)",
        "$h=[ordered]@{a=1;b=2}; $h.Keys.SyncRoot.AddRange(@(3))",
    ] {
        limited(source, collections(2), Resource::CollectionItems, 2);
        evaluate(source, collections(3)).unwrap();
    }
    assert_eq!(
        evaluate("$h=@{a=1;b=2}; $h.set_Item('A',3); $h.a", collections(2)).unwrap(),
        [Value::Int32(3)]
    );
    assert_eq!(
        evaluate(
            "$h=[ordered]@{a=1;b=2}; $h.Keys.SyncRoot.GetRange(0,1).SetRange(0,@(3)); $h.Count",
            collections(2)
        )
        .unwrap(),
        [Value::Int32(2)]
    );
}

#[test]
fn default_allows_padding_past_the_previous_cutoff() {
    assert_eq!(
        evaluate("'a'.PadRight(1048577).Length", ExecutionLimits::default()).unwrap(),
        [Value::Int32(1_048_577)]
    );
}

#[test]
fn nested_method_conversions_propagate_the_resource_error() {
    for source in [
        "$x=[string[]]::new(1); $x.Set(0,1234567)",
        "$x=[string[]]::new(1); $x.Set(0,('abc','de'))",
        "$x=[char[]]::new(8); $n=7; (1234567).TryFormat($x,[ref]$n)",
    ] {
        limited(source, strings(5), Resource::StringUnits, 5);
    }
    limited(
        "'abc'.CopyTo(0,'abcdef',0,1)",
        collections(5),
        Resource::CollectionItems,
        5,
    );
}

#[test]
fn detached_dictionary_index_and_serialization_fields_have_limits() {
    for source in [
        "$h=[ordered]@{A=2;B=3}; $h.Keys.SyncRoot.Clear(); $h.Add('C',4)",
        "$t=[runtime.serialization.serializationinfo]::new([int],[runtime.serialization.formatterconverter]::new()); $t.AddValue('a',1); $t.AddValue('b',2); $t.AddValue('c',3)",
    ] {
        limited(source, collections(2), Resource::CollectionItems, 2);
        evaluate(source, collections(3)).unwrap();
    }
}

#[test]
fn normalization_checks_text_but_can_compare_without_materializing_it() {
    limited(
        "'ﬃ'.Normalize([Text.NormalizationForm]::FormKD)",
        strings(2),
        Resource::StringUnits,
        2,
    );
    assert_eq!(
        evaluate(
            "'ﬃ'.IsNormalized([Text.NormalizationForm]::FormKD)",
            strings(2)
        )
        .unwrap(),
        [Value::Boolean(false)]
    );
}

#[test]
fn enum_arrays_parse_aliased_names_without_materializing_the_join() {
    let source = "$x='OrdinalIgnoreCase'.PadRight(4096); 'ABC'.Equals('abc', ((,$x)*1024))";
    assert_eq!(
        evaluate(source, strings(4096)).unwrap(),
        [Value::Boolean(true)]
    );
    assert_eq!(
        evaluate("'ABC'.Equals('abc', @('1'))", strings(3)).unwrap(),
        [Value::Boolean(true)]
    );
    for (source, text) in [
        ("'ABC'.Equals('abc', @('1','1'))", "1,1"),
        (
            "'ABC'.Equals('abc', ('Ordinal',2))",
            "Ordinal,InvariantCulture",
        ),
        (
            "$x='Ordinal'; 'ABC'.Equals('abc', ($x,$x,'InvariantCulture'))",
            "Ordinal,Ordinal,InvariantCulture",
        ),
    ] {
        let n = text.len();
        limited(
            source,
            strings(n - 1),
            Resource::StringUnits,
            (n - 1) as u64,
        );
        assert!(
            matches!(
                evaluate(source, strings(n)),
                Err(Error::Invocation { id: "MethodArgumentConversionInvalidCastArgument", message, .. })
                    if message.contains(&format!("Cannot convert value \"{text}\""))
            ),
            "{source}"
        );
    }
}

#[test]
fn split_keeps_the_first_matching_separator_among_aliases() {
    let source = r#"
        $long = 'x'.PadRight(4096)
        $d = '--'
        $s = [string[]](($long,$d,'-',$d)*1024)
        'a---b'.Split($s,[StringSplitOptions]::None)
    "#;
    assert_eq!(
        evaluate(source, strings(4096)).unwrap(),
        [
            Value::String("a".into()),
            Value::String("".into()),
            Value::String("b".into())
        ]
    );
}
