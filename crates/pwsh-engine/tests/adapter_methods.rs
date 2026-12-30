//! PowerShell 7.7.1 direct and bound adapter regression probes.
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn events(source: &str) -> Vec<Result<Value, &'static str>> {
    let mut session = Session::default();
    let mut records = Vec::new();
    let state = run_with_streams(&mut session, source, |result| {
        records.push(
            result
                .map(|v| v.value().clone())
                .map_err(|e| e.stream_record().unwrap().0),
        );
        Continue(())
    });
    assert_eq!(state.unwrap(), Continue(()), "{records:?}");
    assert_eq!(session.live_objects(), 0);
    records
}

fn outputs(source: &str) -> Vec<Value> {
    events(source).into_iter().map(Result::unwrap).collect()
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

const INFO: &str = r#"
    $f=[Runtime.Serialization.FormatterConverter]::new()
    $i=[Runtime.Serialization.SerializationInfo]::new([int],$f)
"#;

#[test]
fn same_arity_calls_bind_before_converting_values() {
    assert_eq!(
        events(
            r#"
        'a97b'.Replace(97,'!')
        'a97b'.Replace.Invoke(97,98)
        'abc'.Replace([char]97,'xy')
        'abc'.Replace($true,'X')
        'abc'.Replace([Text.Rune]::new(97),98)
        'abc'.Replace([Text.Rune]::new(97),'xy')
        'ABC'.Contains([char[]]@(65))
        'ABC'.IndexOf.Invoke([char[]]@(65))
        'a b'.Split([Management.Automation.Language.NullString]::Value).Length
        [stringcomparer]::Ordinal.Compare(65,'65')
        [stringcomparer]::Ordinal.Compare.Invoke('65',65)
        'a,,b'.Split(',',[StringSplitOptions]::RemoveEmptyEntries)
        'a,,b'.Split(',',1)
        'a,,b'.Split(',','RemoveEmptyEntries')
        'abAa'.IndexOf('A','OrdinalIgnoreCase')
        'abAa'.IndexOf('A',[StringComparison]::OrdinalIgnoreCase)
    "#
        ),
        [
            Ok(text("a!b")),
            Ok(text("b97b")),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(text("bbc")),
            Ok(text("xybc")),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(0)),
            Ok(Value::Int32(1)),
            Err("ArgumentException"),
            Ok(Value::Int32(0)),
            Ok(text("a")),
            Ok(text("b")),
            Ok(text("a,,b")),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Int32(0))
        ]
    );
}

#[test]
fn enum_identity_width_and_flags_survive_both_call_paths() {
    for invoke in ["", ".Invoke"] {
        let source = r#"
            $e=[StringComparison]::Ordinal
            $a=[StringSplitOptions]'RemoveEmptyEntries, TrimEntries'
            $n=[Text.NormalizationForm]::FormKD
            $c=[TypeCode]::Int32
            $p=[cultureinfo]::InvariantCulture
            $a.HasFlag@([StringSplitOptions]::TrimEntries)
            $e.HasFlag@([StringComparison]::OrdinalIgnoreCase)
            $a.ToString@('F')
            $e.ToString@('x')
            $n.ToString@('D',$p)
            $e.CompareTo@([StringComparison]::OrdinalIgnoreCase)
            $n.GetHashCode@()
            $c.GetTypeCode@()
            $e.ToType@([StringComparison],$p)
            $c.ToType@([int],$p)
            $a.ToBoolean@($p)
            $e.ToByte@($p)
            $e.ToSByte@($p)
            $n.ToChar@($p)
            $c.ToInt16@($p)
            $c.ToUInt16@($p)
            $e.ToInt32@($p)
            $e.ToUInt32@($p)
            $a.ToInt64@($p)
            $a.ToUInt64@($p)
            $n.ToDouble@($p)
            $n.ToSingle@($p)
            $a.ToDecimal@($p)
        "#
        .replace('@', invoke);
        assert_eq!(
            outputs(&source),
            [
                Value::Boolean(true),
                Value::Boolean(false),
                text("RemoveEmptyEntries, TrimEntries"),
                text("00000004"),
                text("6"),
                Value::Int32(-1),
                Value::Int32(6),
                Value::from(pwsh_runtime::enums::TypeCode::Int32),
                Value::from(pwsh_runtime::enums::StringComparison::Ordinal),
                Value::Int32(9),
                Value::Boolean(true),
                Value::Byte(4),
                Value::SByte(4),
                Value::Char(6),
                Value::Int16(9),
                Value::UInt16(9),
                Value::Int32(4),
                Value::UInt32(4),
                Value::Int64(3),
                Value::UInt64(3),
                Value::Double(6.),
                Value::Single(6.),
                Value::Decimal(pwsh_runtime::Decimal::new([3, 0, 0], false, 0).unwrap())
            ]
        );
    }
}

#[test]
fn incompatible_enum_and_conversion_arguments_preserve_exception_ids() {
    let source = INFO.to_owned()
        + r#"
        $e=[StringComparison]::Ordinal
        $e.CompareTo(4)
        $e.HasFlag(4)
        $e.HasFlag.Invoke([TypeCode]::Int32)
        $e.ToDateTime($null)
        $e.ToString.Invoke('Q')
        $e.ToString(1)
        $e.ToString([char]'x')
        $f.Convert(1,[TypeCode]::String)
        $f.Convert.Invoke(1,[int64])
        $f.Convert(1,9)
        $f.Convert(1,'string')
        $f.Convert(1,17)
        $f.Convert(1,[TypeCode]::DBNull)
        $f.Convert($null,[string])
        $f.ToByte(256)
        $f.ToInt32('1,000')
        $f.ToInt32.Invoke('nope')
        $f.ToInt32(2.5)
        $f.ToInt32.Invoke(3.5)
    "#;
    assert_eq!(
        events(&source),
        [
            Err("ArgumentException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("DotNetMethodException"),
            Err("InvalidCastException"),
            Err("DotNetMethodException"),
            Err("FormatException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(text("1")),
            Ok(Value::Int64(1)),
            Ok(Value::Int32(1)),
            Ok(text("1")),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("InvalidCastException"),
            Err("ArgumentNullException"),
            Err("OverflowException"),
            Err("FormatException"),
            Err("DotNetMethodException"),
            Ok(Value::Int32(2)),
            Ok(Value::Int32(4))
        ]
    );
}

#[test]
fn typed_fields_and_converters_round_trip_exact_values() {
    let mut source = INFO.to_owned();
    for suffix in ["", ".Invoke"] {
        for (ty, expr, expected) in [
            ("Boolean", "$true", Value::Boolean(true)),
            ("Char", "[char]'A'", Value::Char(65)),
            ("Byte", "[byte]255", Value::Byte(255)),
            ("SByte", "[sbyte]-8", Value::SByte(-8)),
            ("Int16", "[int16]-55", Value::Int16(-55)),
            ("UInt16", "[uint16]17", Value::UInt16(17)),
            ("Int32", "-9", Value::Int32(-9)),
            ("UInt32", "[uint32]42", Value::UInt32(42)),
            ("Int64", "42L", Value::Int64(42)),
            ("UInt64", "[uint64]31", Value::UInt64(31)),
            ("Single", "[single]1.5", Value::Single(1.5)),
            ("Double", "2.25", Value::Double(2.25)),
            (
                "Decimal",
                "4.25d",
                Value::Decimal(pwsh_runtime::Decimal::new([425, 0, 0], false, 2).unwrap()),
            ),
            (
                "DateTime",
                "[datetime]::MinValue",
                Value::DateTime(
                    pwsh_runtime::DateTime::new(0, pwsh_runtime::DateTimeKind::Unspecified)
                        .unwrap(),
                ),
            ),
            ("String", "'abc'", text("abc")),
        ] {
            source.truncate(INFO.len());
            source.push_str(&format!("$i.AddValue{suffix}('a',{expr}); $i.Get{ty}{suffix}('a'); $f.To{ty}{suffix}({expr}); $i.GetValue{suffix}('a',[object])"));
            assert_eq!(outputs(&source), vec![expected; 3], "{source}");
        }
    }
}

#[test]
fn recorded_type_controls_unboxing_and_conversion() {
    assert_eq!(
        events(
            &(INFO.to_owned()
                + r#"
        $i.AddValue('a','23',[int])
        $i.AddValue.Invoke('A',12,[string])
        $i.AddValue('empty',$null,[int])
        $i.AddValue('n','23',[object])
        $i.AddValue('a',1000)
        $i.GetInt32('a')
        $i.GetString('A')
        $i.GetInt32('empty')
        $i.GetValue('a',[int])
        $i.GetValue.Invoke('A',[string])
        $i.GetInt32('n')
        $i.GetInt32.Invoke('missing')
        $i.MemberCount
    "#)
        ),
        [
            Err("SerializationException"),
            Err("InvalidCastException"),
            Err("InvalidCastException"),
            Err("NullReferenceException"),
            Ok(text("23")),
            Ok(Value::Int32(12)),
            Ok(Value::Int32(23)),
            Err("DotNetMethodException"),
            Ok(Value::Int32(4))
        ]
    );
}

#[test]
fn cursor_keeps_a_snapshot_and_metadata_resets_only_on_type_change() {
    assert_eq!(
        events(
            &(INFO.to_owned()
                + r#"
        $i.AssemblyName='A'
        $i.FullTypeName='B'
        $i.SetType([int])
        $i.AssemblyName
        $i.get_FullTypeName.Invoke()
        $i.IsAssemblyNameSetExplicit
        $i.SetType.Invoke([string])
        $i.IsFullTypeNameSetExplicit
        $i.ObjectType.FullName
        $i.AddValue('first',12,[object])
        $i.AddValue('second',$i)
        $c=$i.GetEnumerator()
        $i.AddValue('late',33)
        $c.get_Current()
        $c.MoveNext()
        $c.Current.Name
        $c.Value
        $c.ObjectType.FullName
        $c.MoveNext.Invoke()
        $c.Current.Value.MemberCount
        $c.MoveNext()
        $c.Reset()
        $c.MoveNext()
        $c.get_Name()
    "#)
        ),
        [
            Ok(text("A")),
            Ok(text("B")),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(text("System.String")),
            Err("InvalidOperationException"),
            Ok(Value::Boolean(true)),
            Ok(text("first")),
            Ok(Value::Int32(12)),
            Ok(text("System.Object")),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(3)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(text("first"))
        ]
    );
}

#[test]
fn converter_distinguishes_virtual_to_string_from_change_type() {
    assert_eq!(
        events(
            &(INFO.to_owned()
                + r#"
        $f.ToString([int])
        $f.ToString.Invoke([cultureinfo]'en-US')
        $f.ToString([stringcomparer]::Ordinal)
        $f.ToString([int[]]@(1,2))
        $f.ToString([Management.Automation.Language.NullString]::Value)
        $f.Convert([int],[object])
        $f.Convert.Invoke([int[]]@(1,2),[TypeCode]::Object)
        $f.Convert([stringcomparer]::Ordinal,[string])
    "#)
        ),
        [
            Ok(text("System.Int32")),
            Ok(text("en-US")),
            Ok(text("System.OrdinalCaseSensitiveComparer")),
            Ok(text("System.Int32[]")),
            Ok(Value::Null),
            Err("InvalidCastException"),
            Err("DotNetMethodException"),
            Err("InvalidCastException")
        ]
    );
}

#[test]
fn partial_dates_use_the_session_clock_in_local_time() {
    use std::time::Duration;
    use std::time::UNIX_EPOCH;
    let mut session = Session::default();
    session.set_clock(Some(UNIX_EPOCH - Duration::from_secs(60)));
    session.set_time_zone(pwsh_runtime::TimeZone::fixed(60).unwrap());
    let mut results = Vec::new();
    let source = INFO.to_owned()
        + r#"
        $f.ToDateTime('1.2').ToString('O')
        $f.ToDateTime.Invoke('Jan 2').ToString('O')
        $f.ToDateTime('22:30').ToString('O')
        $f.ToDateTime('03/2024').ToString('O')
    "#;
    let state = run_with_streams(&mut session, &source, |r| {
        results.push(r.unwrap().value().clone());
        Continue(())
    });
    assert_eq!(state.unwrap(), Continue(()));
    assert_eq!(
        results,
        [
            "1970-01-02T00:00:00.0000000",
            "1970-01-02T00:00:00.0000000",
            "1970-01-01T22:30:00.0000000",
            "2024-03-01T00:00:00.0000000"
        ]
        .map(text)
    );
}

#[test]
fn pipelines_consume_only_remaining_serialization_entries() {
    assert_eq!(
        outputs(
            &(INFO.to_owned()
                + r#"
        $i.AddValue('a',1)
        $i.AddValue('A',2)
        $c=$i.GetEnumerator()
        $c.MoveNext()
        $c | ForEach-Object { $_.Name; $_.Value }
        $c.MoveNext()
        $c.Reset()
        $v=@($c)
        $v[0].Name
        $v[1].Value
        $i.GetEnumerator() | ForEach-Object { $_.Name }
    "#)
        ),
        [
            Value::Boolean(true),
            text("A"),
            Value::Int32(2),
            Value::Boolean(false),
            text("a"),
            Value::Int32(2),
            text("a"),
            text("A")
        ]
    );
}

#[test]
fn explicit_cast_constraints_apply_to_the_direct_call_only() {
    let source = r#"
        $s='abAb aab'
        $a=[char]'a'
        $b=[char]'b'
        $s.Split([char]'a',$null).Length
        $s.Split($a,$null).Length
        $s.Split.Invoke([char]'a',$null).Length
        $s.Replace('ab',[char]'b')
        $s.Replace('ab',$b)
        $s.Replace.Invoke('ab',[char]'b')
        $x=[ordered]@{A=10}
        $x.get_Item([object]0)
        $x.get_Item(0)
        $x.get_Item.Invoke([object]0)
        $x.get_Item([int16]0)
        'abcdef'.Substring([StringComparison]::Ordinal)
    "#;
    assert_eq!(
        events(source),
        [
            Ok(Value::Int32(0)),
            Ok(Value::Int32(4)),
            Ok(Value::Int32(4)),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(text("bAb ab")),
            Ok(text("bAb ab")),
            Ok(Value::Null),
            Ok(Value::Int32(10)),
            Ok(Value::Int32(10)),
            Ok(Value::Null),
            Ok(text("ef"))
        ]
    );
}

#[test]
fn typed_array_positions_resolve_before_rank_validation() {
    assert_eq!(
        events(
            r#"
        $a=[int[,]]::new(2,2)
        $a.SetValue(33,[object[]]@(1,0))
        $a.GetValue([object[]]@(1,0))
        $a.GetValue.Invoke(1L,0L)
        $a.GetValue('a')
        $a.GetValue.Invoke('a')
        $a.GetValue([uint64]4294967296)
        $a.GetValue([object[]]@(1,'0'))
        $a.GetValue.Invoke(@())
        $a.GetValue(1,0)
    "#
        ),
        [
            Ok(Value::Int32(33)),
            Ok(Value::Int32(33)),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentOutOfRangeException"),
            Err("MethodCountCouldNotFindBest"),
            Err("DotNetMethodException"),
            Ok(Value::Int32(33))
        ]
    );
}

#[test]
fn converter_validates_types_before_null_values_and_unboxes_enums() {
    assert_eq!(
        events(
            &(INFO.to_owned()
                + r#"
        $f.Convert($null,'bogus')
        $f.Convert($null,17)
        $f.Convert($null,[TypeCode]::Empty)
        $f.Convert([char[]]'ab',[char[]])
        $i.AddValue('k',[typecode]::String,[int])
        $i.GetInt32('k')
        $i.AddValue('uri','link',[uri])
        $i.GetValue('uri',[object])
    "#)
        ),
        [
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentNullException"),
            Ok(Value::Char(97)),
            Ok(Value::Char(98)),
            Ok(Value::Int32(18)),
            Ok(text("link"))
        ]
    );
}

#[test]
fn repeated_current_reads_produce_equal_serialization_entry_keys() {
    assert_eq!(
        outputs(
            &(INFO.to_owned()
                + r#"
        $i.AddValue('a',12)
        $cursor=$i.GetEnumerator()
        $cursor.MoveNext()
        $a=$cursor.Current
        $b=$cursor.get_Current()
        $a.Equals($b)
        $a.GetHashCode().Equals($b.GetHashCode())
        $map=@{}
        $map.Add($a,42)
        $map.get_Item($b)
    "#)
        ),
        [
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Int32(42)
        ]
    );
}

#[test]
fn repeated_ref_captures_have_independent_types_and_shared_storage() {
    assert_eq!(
        outputs(
            r#"
        $n=0
        $first=[ref]$n
        $first.Equals([ref]$n)
        $n='bad'
        $second=[ref]$n
        $first.GetType().FullName.Contains('System.Int32')
        $second.GetType().FullName.Contains('System.String')
        $first.Value
        $first.Value=4
        $second.Value
        $n
        $second.Value=8
        $first.Value
    "#
        ),
        [
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Boolean(true),
            text("bad"),
            Value::Int32(4),
            Value::Int32(4),
            Value::Int32(8)
        ]
    );
}
