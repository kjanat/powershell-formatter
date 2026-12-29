use pwsh_engine::Error;
use pwsh_engine::run;
use pwsh_runtime::Array;
use pwsh_runtime::Decimal;
use pwsh_runtime::Object;
use pwsh_runtime::Retained;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn collect(session: &mut Session, source: &str) -> Vec<Retained> {
    let mut output = Vec::new();
    assert_eq!(
        run(session, source, |r| {
            output.push(r);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    output
}

fn scalars(source: &str) -> Vec<Value> {
    collect(&mut Session::default(), source)
        .iter()
        .map(|r| r.value().clone())
        .collect()
}

fn array<'a>(session: &'a Session, value: &Value) -> &'a Array {
    let Value::Object(h) = *value else {
        panic!("{value:?}")
    };
    let Object::Array(a) = session.inspect(h).unwrap() else {
        panic!()
    };
    a
}

#[test]
fn suffixed_literals_and_checked_numeric_conversions() {
    assert_eq!(
        scalars(
            "255uy; -128y; 65535us; -32768s; 4294967295u; 18446744073709551615ul; [System.UInt64]::mAxVaLuE"
        ),
        [
            Value::Byte(u8::MAX),
            Value::SByte(i8::MIN),
            Value::UInt16(u16::MAX),
            Value::Int16(i16::MIN),
            Value::UInt32(u32::MAX),
            Value::UInt64(u64::MAX),
            Value::UInt64(u64::MAX),
        ]
    );
    assert_eq!(
        scalars(
            "[short]2.5; [LONG]3.5; [int]-2.5d; [int]-3.5d; [float]1.75; [double]5; [byte]$null; [int]'46'"
        ),
        [
            Value::Int16(2),
            Value::Int64(4),
            Value::Int32(-2),
            Value::Int32(-4),
            Value::Single(1.75),
            Value::Double(5.0),
            Value::Byte(0),
            Value::Int32(46),
        ]
    );
}

#[test]
fn exact_decimal_scale_is_independent_of_floating_casts() {
    assert_eq!(
        scalars(
            "79228162514264337593543950335d; -0.00300d; [decimal]0.5; [decimal]1.25; [decimal]5e-29; [decimal]6e-29; [decimal]::MaxValue"
        ),
        [
            Value::Decimal(Decimal::new([u32::MAX; 3], false, 0).unwrap()),
            Value::Decimal(Decimal::new([300, 0, 0], true, 5).unwrap()),
            Value::Decimal(Decimal::new([5, 0, 0], false, 1).unwrap()),
            Value::Decimal(Decimal::new([125, 0, 0], false, 2).unwrap()),
            Value::Decimal(Decimal::new([0; 3], false, 0).unwrap()),
            Value::Decimal(Decimal::new([1, 0, 0], false, 28).unwrap()),
            Value::Decimal(Decimal::new([u32::MAX; 3], false, 0).unwrap()),
        ]
    );
}

#[test]
fn rectangular_aliases_access_row_major_storage() {
    let mut session = Session::default();
    let output = collect(
        &mut session,
        r#"
        $cube=[byte[,,]]::new(2,3,4)
        $alias=$cube
        $alias[-1,0,2]='56'
        $cube[1,0,2]
        $cube[2,0,0]
        ,$cube
    "#,
    );
    assert_eq!(output[0].value(), &Value::Byte(56));
    assert_eq!(output[1].value(), &Value::Null);
    let cube = array(&session, output[2].value());
    assert_eq!(cube.dimensions(), &[2, 3, 4]);
    assert_eq!(cube.element_type(), "Byte");
    let mut expected = [0; 24];
    expected[14] = 56;
    assert_eq!(cube.as_ref(), expected.map(Value::Byte));
}

#[test]
fn jagged_constructors_and_casts_preserve_distinct_rows_and_existing_aliases() {
    assert_eq!(
        scalars(
            r#"
        $rows = [int[][]]::new(2,3)
        $rows[1][0] = 8
        $rows[0][0]
        $rows[1][0]
        $row = [int[]](3,5)
        $cast = [int[][]]@($row,$row,$null)
        $cast[0][-1] = '42'
        $row[1]
        $cast[1][1]
        $cast[2]
    "#
        ),
        [
            Value::Int32(0),
            Value::Int32(8),
            Value::Int32(42),
            Value::Int32(42),
            Value::Null
        ]
    );
}

#[test]
fn slices_and_ordered_indexers_distinguish_positions_from_names() {
    assert_eq!(
        scalars(
            r#"
        $m = [ordered]@{ beta=2; alpha=4 }
        $m[1] = 7
        $m['BETA'] = 5
        $m[-1,0]
        $m['alpha']
        $a = [int[]](1,2,3)
        $a[-1,0,99]
        '雪a'[0]
    "#
        ),
        [
            Value::Int32(7),
            Value::Int32(5),
            Value::Int32(7),
            Value::Int32(3),
            Value::Int32(1),
            Value::Char(0x96ea)
        ]
    );
}

#[test]
fn invalid_requests_do_not_wrap_or_allocate_large_arrays() {
    let mut session = Session::default();
    for source in [
        "[System.int]1",
        "[System.float[]]::new(1)",
        "[double]'inf'",
        "[char]$true",
        "[char]65.0",
        "[char]65d",
        "[int[,]]::new(0,2147483647)",
        "[byte]256",
        "[uint16]-1",
        "[int[]]::new(-1)",
        "[int[,]]::new(2)",
        "[int[,,]]::new(2147483647,2147483647,2147483647)",
        "[int[][]]::new(100000,100000)",
        "$a=[byte[]](3,4); $a[0]=300",
    ] {
        let result = run(&mut session, source, |_| panic!("{source}"));
        assert!(
            matches!(result, Err(Error::Unsupported(_))),
            "{source}: {result:?}"
        );
        assert_eq!(session.live_objects(), 0);
    }
}

#[test]
fn singleton_slices_and_reference_array_covariance() {
    let mut session = Session::default();
    let output = collect(
        &mut session,
        r#"
        $a = [string[]]('a','b')
        $b = [object[]]$a
        $b[0] = 45
        $a[0]
        ,$a[@(1)]
        $m = [int[,]]::new(1,2)
        $m[0,1] = 29
        ,$m[(0,1),(3,0)]
    "#,
    );
    assert_eq!(output[0].value(), &Value::String("45".into()));
    let slice = array(&session, output[1].value());
    assert_eq!(slice.element_type(), "Object");
    assert_eq!(slice.as_ref(), &[Value::String("b".into())]);
    assert_eq!(
        array(&session, output[2].value()).as_ref(),
        &[Value::Int32(29), Value::Null]
    );
}

#[test]
fn boolean_casts_consider_array_length_and_the_singleton_element() {
    assert_eq!(
        scalars(
            r#"
            [bool]@()
            [bool]@(0)
            [bool]@(0,0)
            [bool]@($null)
            [bool]@{}
            [bool](,@())
            [bool](,@(0))
            $a = [object[]]::new(1)
            $a[0] = $a
            [bool]$a
            "#
        ),
        [false, false, true, false, true, false, true, true].map(Value::Boolean)
    );
}

#[test]
fn string_collection_indexers_preserve_aliases_and_missing_slice_positions() {
    assert_eq!(
        scalars(
            r#"
            $defs = 'abc'.ToUpper.OverloadDefinitions
            $alias = $defs
            $alias[-1] = 42
            $defs[0,99,-1]
            $defs[0] = $null
            $alias[0]
            "#
        ),
        [
            Value::String("string ToUpper()".into()),
            Value::Null,
            Value::String("42".into()),
            Value::String("".into())
        ]
    );
}

#[test]
fn signed_unsigned_array_casts_keep_the_source_type_and_storage() {
    assert_eq!(
        scalars(
            r#"
            $bytes = [byte[]](255, 0)
            $signed = [sbyte[]]$bytes
            $signed[1] = 254
            $bytes[1]
            $signed[0]
            $grid = [uint16[,]]::new(1,2)
            $shorts = [short[,]]$grid
            $shorts[0,1] = 65535
            $grid[0,1]
            $rows = [int[][]]::new(1,2)
            $unsigned = [uint[][]]$rows
            $unsigned[0][0] = -9
            $rows[0][0]
            $unsigned[0] = [uint[]](4294967295u, 2)
            $rows[0][0]
            $wide = [long[]](-1, 0)
            $alias = [ulong[]]$wide
            $alias[0]
            "#
        ),
        [
            Value::Byte(254),
            Value::Byte(255),
            Value::UInt16(65535),
            Value::Int32(-9),
            Value::UInt32(u32::MAX),
            Value::Int64(-1)
        ]
    );
}

#[test]
fn numeric_strings_are_literals_without_script_evaluation() {
    assert_eq!(
        scalars(
            r#"
            [int]'1kB'
            [double]'0xFF'
            [byte]'0b1010'
            [sbyte]'0xff'
            [uint]'0xFFFFFFFF'
            [ulong]'0xFFFFFFFFFFFFFFFF'
            [long]' -1.5kb '
            [decimal]'0.100d'
            [int[]]('1mb','2.5d','')
            "#
        ),
        [
            Value::Int32(1024),
            Value::Double(255.0),
            Value::Byte(10),
            Value::SByte(-1),
            Value::UInt32(u32::MAX),
            Value::UInt64(u64::MAX),
            Value::Int64(-1536),
            Value::Decimal(Decimal::new([100, 0, 0], false, 3).unwrap()),
            Value::Int32(1048576),
            Value::Int32(2),
            Value::Int32(0)
        ]
    );
    for text in [
        "1kb;2",
        "2 # comment",
        "1;",
        "(4)",
        "2+3",
        "$true",
        "1kb | Write-Output",
        "1kb\n2",
        "1; throw 1",
    ] {
        let source = format!("[int]'{text}'");
        assert!(
            matches!(
                run(&mut Session::default(), &source, |_| panic!()),
                Err(Error::Unsupported(_))
            ),
            "{source}"
        );
    }
}

#[test]
fn string_casts_join_only_the_outer_collection() {
    assert_eq!(
        scalars(
            r#"
            [string]@{A=2}
            [string][ordered]@{}
            [string]($null,1,$null)
            [string]([byte[]](3,5),$null,@{})
            [string][int[,]]::new(1,2)
            $x=[object[]]::new(1)
            $x[0]=$x
            [string]$x
        "#
        ),
        [
            "System.Collections.Hashtable",
            "System.Collections.Specialized.OrderedDictionary",
            " 1 ",
            "System.Byte[]  System.Collections.Hashtable",
            "0 0",
            "System.Object[]"
        ]
        .map(|s| Value::String(s.into()))
    );
}

#[test]
fn malformed_decimal_exponents_fail_without_discarding_later_output() {
    let mut session = Session::default();
    let mut records = Vec::new();
    let source = r#"
        [decimal]'1e-9999999999x'
        [decimal]'79228162514264337593543950336'
        [decimal]'1e-9999999999'
    "#;
    let result = pwsh_engine::run_with_streams(&mut session, source, |event| {
        records.push(
            event
                .map(|v| v.value().clone())
                .map_err(|e| e.stream_record().unwrap()),
        );
        Continue(())
    });
    assert_eq!(result.unwrap(), Continue(()));
    let id = "InvalidCastFromStringToDecimal";
    assert_eq!(records, [
        Err((id, r#"Cannot convert value "1e-9999999999x" to type "System.Decimal". Error: "The input string '1e-9999999999x' was not in a correct format.""#.into())),
        Err((id, r#"Cannot convert value "79228162514264337593543950336" to type "System.Decimal". Error: "Value was either too large or too small for a Decimal.""#.into())),
        Ok(Value::Decimal(Decimal::new([0; 3], false, 28).unwrap()))
    ]);
}

#[test]
fn decimal_text_keeps_its_precision_and_scale() {
    let result = scalars(
        "[decimal]'1.1'; [decimal]'1.1000'; [decimal]'1.1E-2'; [decimal]'1.23456789012345678901234567895'; [decimal]'1,234.50'; [decimal]'1.5kb'; [decimal]1.1; [decimal]'  -0.00300  '; [decimal]'79228162514264337593543950335'",
    );
    let actual = result
        .iter()
        .map(|v| match v {
            Value::Decimal(d) => d.to_string(),
            _ => panic!(),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            "1.1",
            "1.1000",
            "0.011",
            "1.2345678901234567890123456790",
            "1234.50",
            "1536",
            "1.1000000000000000888178419700",
            "-0.00300",
            "79228162514264337593543950335"
        ]
    );
}
