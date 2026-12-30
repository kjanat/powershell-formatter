//! Scalar overload and IConvertible probes checked against PowerShell 7.7.1.
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn events(source: &str) -> Vec<Result<Value, &'static str>> {
    let mut session = Session::default();
    session.set_culture("en-US");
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

#[test]
fn scalar_comparisons_and_hashes_use_receiver_widths() {
    assert_eq!(
        outputs(
            r#"
        ([byte]255).CompareTo([byte]3)
        ([int16]-23).CompareTo([int16]87)
        ([int]99).CompareTo(1)
        ([char]'A').CompareTo([char]'a')
        ([char]65535).GetHashCode()
        (-1L).GetHashCode()
        (-1).GetShortestBitLength()
        (-3).GetShortestBitLength()
        ([uint64]::MaxValue).GetShortestBitLength()
        (1.200d).GetHashCode()
        (-1.200d).GetHashCode()
        (1.200d).get_Scale()
    "#
        ),
        [
            Value::Int32(252),
            Value::Int32(-110),
            Value::Int32(1),
            Value::Int32(-32),
            Value::Int32(-1),
            Value::Int32(0),
            Value::Int32(1),
            Value::Int32(3),
            Value::Int32(64),
            Value::Int32(65548),
            Value::Int32(-2147418100),
            Value::Byte(3)
        ]
    );
}

#[test]
fn equals_and_compare_use_clr_type_identity() {
    assert_eq!(
        events(
            r#"
        (42).Equals(42L)
        (42).Equals.Invoke(42)
        (1.0d).Equals(1d)
        (1).CompareTo('1')
        $true.CompareTo($null)
        $true.Equals(1)
        ([char]'X').Equals('X')
        ([char]'X').Equals('x','OrdinalIgnoreCase')
        ([char]'X').Equals('xyz',1)
        ([char]'a').Equals('A',9)
    "#
        ),
        [
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Err("ArgumentException"),
            Ok(Value::Int32(1)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument")
        ]
    );
}

#[test]
fn bound_numeric_formatting_preserves_precision_and_uses_the_provider() {
    assert_eq!(
        outputs(
            r#"
        $f=(-29).ToString
        $f.Invoke('X8')
        $f.Invoke('D4')
        ([byte]5).ToString('B8')
        (123).ToString('G2')
        (120.00d).ToString()
        (1.125).ToString('F2')
        (1.125d).ToString('F2')
        (3.125d).ToString('E2')
        (0.125).ToString('P2')
        (-1234).ToString('C')
        (12345.25).ToString('N2',[cultureinfo]'de-DE')
        (12345.25).ToString('N',[cultureinfo]::InvariantCulture)
        (-123.456).ToString('0.00;[0.00];zero')
        (2.345).ToString('0.00')
        (23).ToString('0000')
        $true.ToString($null)
    "#
        ),
        [
            "FFFFFFE3",
            "-0029",
            "00000101",
            "1.2E+02",
            "120.00",
            "1.12",
            "1.13",
            "3.13E+000",
            "12.50%",
            "-$1,234.00",
            "12.345,25",
            "12,345.25",
            "[123.46]",
            "2.35",
            "0023",
            "True"
        ]
        .map(text)
    );
}

#[test]
fn convertible_parses_without_powershell_literal_coercions() {
    assert_eq!(
        events(
            r#"
        '  TRUE '.ToBoolean($null)
        '1'.ToBoolean($null)
        '1.2'.ToInt32($null)
        '0x10'.ToByte($null)
        '1,234'.ToInt16($null)
        '1234'.ToUInt16($null)
        '18446744073709551615'.ToUInt64($null)
        '2147483648'.ToInt32($null)
        'A'.ToChar($null)
        'ab'.ToChar($null)
        '3,25'.ToDouble([cultureinfo]'de-DE')
        '1.25'.ToType([single],$null)
        '1e2'.ToDecimal($null)
        '2024-02-29T13:03:04.1234567'.ToDateTime($null).ToString('O')
        '2023-02-29'.ToDateTime($null)
        (2.5d).ToInt32($null)
        (3.5).ToType('long',$null)
        (-1).ToUInt32($null)
        (256).ToByte($null)
        $true.ToChar($null)
        ([char]65).ToDouble($null)
        ([char]65).ToUInt64($null)
        (42).ToType($null,$null)
        (42).ToByte('en-US')
        (42).ToByte.Invoke(@($null))
    "#
        ),
        [
            Ok(Value::Boolean(true)),
            Err("FormatException"),
            Err("FormatException"),
            Err("FormatException"),
            Err("FormatException"),
            Ok(Value::UInt16(1234)),
            Ok(Value::UInt64(u64::MAX)),
            Err("OverflowException"),
            Ok(Value::Char(65)),
            Err("FormatException"),
            Ok(Value::Double(3.25)),
            Ok(Value::Single(1.25)),
            Err("FormatException"),
            Ok(text("2024-02-29T13:03:04.1234567")),
            Err("FormatException"),
            Ok(Value::Int32(2)),
            Ok(Value::Int64(4)),
            Err("OverflowException"),
            Err("OverflowException"),
            Err("InvalidCastException"),
            Err("InvalidCastException"),
            Ok(Value::UInt64(65)),
            Err("ArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Byte(42))
        ]
    );
}

#[test]
fn floating_parts_and_nan_use_clr_conventions() {
    assert_eq!(
        outputs(
            r#"
        $n='NaN'.ToDouble($null)
        $n.Equals($n)
        $n.CompareTo($n)
        $n.CompareTo([double]1)
        $n.GetHashCode()
        $n.GetExponentShortestBitLength()
        $n.GetSignificandBitLength()
        ([single]33).GetExponentShortestBitLength()
        ([single]33).GetSignificandBitLength()
        ([double]0).GetExponentShortestBitLength()
        ([double]0.0625).GetExponentShortestBitLength()
        (1.2d).GetSignificandByteCount()
        (1.2d).GetSignificandBitLength()
        (1.2d).GetExponentByteCount()
        (1.2d).GetExponentShortestBitLength()
    "#
        ),
        [
            Value::Boolean(true),
            Value::Int32(0),
            Value::Int32(-1),
            Value::Int32(2146435072),
            Value::Int32(11),
            Value::Int32(53),
            Value::Int32(3),
            Value::Int32(24),
            Value::Int32(11),
            Value::Int32(3),
            Value::Int32(12),
            Value::Int32(96),
            Value::Int32(1),
            Value::Int32(7)
        ]
    );
}

#[test]
fn default_write_interfaces_fail_without_mutation_but_trywrite_uses_spans() {
    assert_eq!(
        events(
            r#"
        $buf=[byte[]]::new(4)
        $n=123
        $n.WriteBigEndian($buf)
        $n.WriteLittleEndian.Invoke($buf,0)
        $buf[0]
        $buf[3]
        $count=0
        $n.TryWriteBigEndian($buf,[ref]$count)
        $buf[3]
        $count
        $amount=1.20d
        $amount.TryWriteSignificandLittleEndian($buf,[ref]$count)
        $count
        $buf[3]
        $amount.TryWriteExponentBigEndian($buf,[ref]$count)
        $buf[0]
        $count
        $long=[byte[]]::new(12)
        $amount.TryWriteSignificandLittleEndian($long,[ref]$count)
        $long[0]
        $count
    "#
        ),
        [
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest"),
            Ok(Value::Byte(0)),
            Ok(Value::Byte(0)),
            Ok(Value::Boolean(true)),
            Ok(Value::Byte(123)),
            Ok(Value::Int32(4)),
            Ok(Value::Boolean(false)),
            Ok(Value::Int32(0)),
            Ok(Value::Byte(123)),
            Ok(Value::Boolean(true)),
            Ok(Value::Byte(93)),
            Ok(Value::Int32(1)),
            Ok(Value::Boolean(true)),
            Ok(Value::Byte(120)),
            Ok(Value::Int32(12))
        ]
    );
}

#[test]
fn type_codes_and_member_flags_stay_typed() {
    assert_eq!(
        events(
            r#"
        'x'.GetTypeCode()
        (1.00d).GetTypeCode()
        $true.GetTypeCode()
        $method='a'.ToString.MemberType
        $property='a'.Chars.MemberType
        $method.GetTypeCode()
        $method.ToInt32($null)
        $property.ToString('X')
        $method.HasFlag($method)
        $method.HasFlag($property)
        $property.CompareTo($method)
        $method.HasFlag($null)
        $method.HasFlag('Method')
        $method.ToString('N')
        $method.ToString.Invoke('D')
    "#
        ),
        [
            Ok(Value::from(pwsh_runtime::enums::TypeCode::String)),
            Ok(Value::from(pwsh_runtime::enums::TypeCode::Decimal)),
            Ok(Value::from(pwsh_runtime::enums::TypeCode::Boolean)),
            Ok(Value::from(pwsh_runtime::enums::TypeCode::Int32)),
            Ok(Value::Int32(64)),
            Ok(text("00000200")),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Int32(1)),
            Err("ArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("FormatException"),
            Ok(text("64"))
        ]
    );
}

#[test]
fn surrogate_units_round_trip_across_convertible_calls() {
    assert_eq!(
        outputs(
            r#"
        $unit='😀'.Substring(0,1)
        $unit.GetTypeCode()
        $unit.ToChar($null)
        ([char]0xd83d).ToString().Length
        ([char]0xde00).ToType([string],$null).ToChar($null)
    "#
        ),
        [
            Value::from(pwsh_runtime::enums::TypeCode::String),
            Value::Char(0xd83d),
            Value::Int32(1),
            Value::Char(0xde00)
        ]
    );
}

#[test]
fn custom_sections_exponents_and_hexadecimal_floats() {
    assert_eq!(
        outputs(
            r#"
        (12345).ToString('000-000')
        (123450).ToString('#.####E+00')
        (0.00001).ToString('0.##;[0.##];zero')
        (1.25).ToString('X4')
        (-32.5).ToString('X4')
        (1.53125).ToString('x1')
        (1.999).ToString('X2')
        (0.0).ToString('x')
        (123450).ToString('R3')
        (1.25).ToString('F65536').Length
        (1).ToString('D65536').Length
    "#
        ),
        [
            text("012-345"),
            text("1.2345E+05"),
            text("zero"),
            text("0X1.4000P+0"),
            text("-0X1.0400P+5"),
            text("0x1.8p+0"),
            text("0X1.00P+1"),
            text("0x0p+0"),
            text("1.23E+05"),
            Value::Int32(65538),
            Value::Int32(65536)
        ]
    );
}

#[test]
fn culture_profiles_preserve_signs_group_sizes_and_patterns() {
    assert_eq!(
        outputs(
            r#"
            $n=-1234567.875
            $n.ToString('C',[cultureinfo]'ko-KR')
            $n.ToString('C',[cultureinfo]'ne-NP')
            $n.ToString('C',[cultureinfo]'es-MX')
            $n.ToString('C',[cultureinfo]'DE-ch')
            $n.ToString('P',[cultureinfo]'tr-TR')
            $n.ToString('P',[cultureinfo]'en-IN')
            $n.ToString('N',[cultureinfo]'en-US-POSIX')
            $n.ToString('N',[cultureinfo]'sv-SE')
            $n.ToString('N',[cultureinfo]'ar-EG')
            $n.ToString('N',[cultureinfo]'ar-EG').ToDouble([cultureinfo]'ar-EG')
            $n.ToString('#,##0.00',[cultureinfo]'hi-IN')
            $n.ToString('C',[cultureinfo]::InvariantCulture)
        "#
        ),
        [
            text("-₩1,234,568"),
            text("-नेरू 12,34,567.88"),
            text("-$1,234,567.88"),
            text("CHF-1’234’567.88"),
            text("-%123.456.787,500"),
            text("-12,34,56,787.500%"),
            text("-1234567.875000"),
            text("−1\u{a0}234\u{a0}567,875"),
            text("\u{61c}-1٬234٬567٫875"),
            Value::Double(-1234567.875),
            text("-12,34,567.88"),
            text("(¤1,234,567.88)")
        ]
    );
}

#[test]
fn dates_use_local_order_and_recognize_written_english_months() {
    assert_eq!(
        outputs(
            r#"
        'Jan 2, 2024'.ToDateTime($null).ToString('d',[cultureinfo]'ko-KR')
        '2 January 2024'.ToDateTime($null).ToString('d',[cultureinfo]'ne-NP')
        'February 29, 2024 9:43 PM'.ToDateTime($null).ToString('s')
        '01/02/2024'.ToDateTime([cultureinfo]'en-US').ToString('yyyy-MM-dd')
        '01/02/2024'.ToDateTime([cultureinfo]'en-IN').ToString('yyyy-MM-dd')
        '01/02/2024'.ToDateTime([cultureinfo]'es-MX').ToString('yyyy-MM-dd')
    "#
        ),
        [
            "2024. 1. 2.",
            "2024/1/2",
            "2024-02-29T21:43:00",
            "2024-01-02",
            "2024-02-01",
            "2024-02-01"
        ]
        .map(text)
    );
}

#[test]
fn localized_months_weekdays_and_genitives_round_trip() {
    for (name, written) in [
        ("en-US", "Tuesday, January 2, 2024"),
        ("fr-FR", "mardi 2 janvier 2024"),
        ("de-DE", "Dienstag, 2. Januar 2024"),
        ("es-ES", "martes, 2 de enero de 2024"),
        ("pl-PL", "wtorek, 2 stycznia 2024"),
    ] {
        let source = format!(
            "$c=[cultureinfo]'{name}'; $v='{written}'.ToDateTime($c); $v.ToString('s'); $v.ToString('D',$c)"
        );
        assert_eq!(
            outputs(&source),
            [text("2024-01-02T00:00:00"), text(written)]
        );
    }
    assert_eq!(
        events(
            r#"
            $c=[cultureinfo]'fr-FR'
            '2 janv. 2024'.ToDateTime($c).ToString('ddd d MMM yyyy',$c)
            'lundi 2 janvier 2024'.ToDateTime($c)
            $c=[cultureinfo]'ru-RU'
            $v='2 января 2024'.ToDateTime($c)
            $v.ToString('MMMM',$c)
            $v.ToString('d MMMM',$c)
        "#
        ),
        [
            Ok(text("mar. 2 janv. 2024")),
            Err("FormatException"),
            Ok(text("январь")),
            Ok(text("2 января"))
        ]
    );
}

#[test]
fn rune_equality_preserves_scalar_identity_and_binds_comparison_arguments() {
    assert_eq!(
        events(
            r#"
        $r=[Text.Rune]::new(65)
        $lower=[Text.Rune]::new(97)
        $r.Equals($lower)
        $r.Equals('A')
        $r.Equals($lower, 'OrdinalIgnoreCase')
        $r.Equals.Invoke($lower, [StringComparison]::Ordinal)
        $r.Equals(97,5)
        $r.Equals([char]'a',1)
        $r.Equals('a',5)
        $r.Equals(97L,5)
        $r.Equals(55296,5)
        $r.Equals.Invoke($lower,9)
        $r.GetHashCode()
        $face=[Text.Rune]::new(128512)
        $face.Equals([Text.Rune]::new(128512),4)
        $face.GetHashCode()
    "#
        ),
        [
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Int32(65)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(128512))
        ]
    )
}

#[test]
fn comparer_uses_string_or_object_overloads_and_consistent_hashes() {
    assert_eq!(
        events(
            r#"
        $c=[StringComparer]::OrdinalIgnoreCase
        $c.Equals([StringComparer]::OrdinalIgnoreCase)
        $c.Equals([StringComparer]::Ordinal)
        $c.Equals('A','a')
        $c.Equals.Invoke('A',[char]'a')
        $c.Equals('1',1)
        $c.Equals(1,'1')
        $c.Equals(1,1L)
        $c.Equals($null,$null)
        $c.Equals($null,'')
        $c.Equals('',$null)
        $c.GetHashCode(42)
        $c.GetHashCode([char]65)
        $c.GetHashCode($null)
        $c.GetHashCode.Invoke(@($null))
        $c.GetHashCode('abc').Equals('ABC'.GetHashCode(5))
        $c.GetHashCode().Equals($c.GetHashCode($c))
        $a=[StringComparer]::InvariantCulture
        $a.Equals('é','é')
        $a.GetHashCode('é').Equals($a.GetHashCode('é'))
    "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(42)),
            Ok(Value::Int32(4259905)),
            Err("ArgumentNullException"),
            Err("DotNetMethodException"),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true))
        ]
    )
}

#[test]
fn calendar_profiles_use_provider_years_months_and_eras() {
    assert_eq!(
        outputs(
            r#"
            $d = '2024-01-02'.ToDateTime($null)
            $d.ToString('D',[cultureinfo]'th-TH')
            $d.ToString('U',[cultureinfo]'th-TH')
            $d.ToString('yyyy-MM-dd MMMM',[cultureinfo]'fa-IR')
            $d.ToString('yyyy-MM-dd gg',[cultureinfo]'ar-SA')
            $d.ToString('s',[cultureinfo]'ar-SA')
            '2567-01-02'.ToDateTime([cultureinfo]'th-TH').ToString('s')
            '20/06/1445'.ToDateTime([cultureinfo]'ar-SA').ToString('s')
            '1402/10/12'.ToDateTime([cultureinfo]'fa-IR').ToString('s')
            '02/01/67'.ToDateTime([cultureinfo]'th-TH').ToString('s')
            '01/01/73'.ToDateTime([cultureinfo]'th-TH').ToString('s')
            '2024-01-02T03:04:05'.ToDateTime([cultureinfo]'ar-SA').ToString('s')
            "#
        ),
        [
            text("วันอังคารที่ 2 มกราคม พ.ศ. 2567"),
            text("วันอังคารที่ 2 มกราคม ค.ศ. 2024 00:00:00"),
            text("1402-10-12 دی"),
            text("1445-06-20 بعد الهجرة"),
            text("2024-01-02T00:00:00"),
            text("2024-01-02T00:00:00"),
            text("2024-01-02T00:00:00"),
            text("2024-01-02T00:00:00"),
            text("2024-01-02T00:00:00"),
            text("1930-01-01T00:00:00"),
            text("2024-01-02T03:04:05"),
        ]
    );
}

#[test]
fn calendar_limits_distinguish_dates_and_times() {
    assert_eq!(
        events(
            r#"
            $p = [cultureinfo]'ar-SA'
            '1900-04-30'.ToDateTime($null).ToString('yyyy-MM-dd',$p)
            '2077-11-16'.ToDateTime($null).ToString('yyyy-MM-dd',$p)
            '1900-04-29'.ToDateTime($null).ToString('yyyy-MM-dd',$p)
            '2077-11-17'.ToDateTime($null).ToString('HH:mm',$p)
            '1317-01-01'.ToDateTime($p)
            '9378-10-13'.ToDateTime([cultureinfo]'fa-IR').ToString('s')
            '9378-10-14'.ToDateTime([cultureinfo]'fa-IR')
            "#
        ),
        [
            Ok(text("1318-01-01")),
            Ok(text("1500-12-30")),
            Err("ArgumentOutOfRangeException"),
            Ok(text("00:00")),
            Err("FormatException"),
            Ok(text("9999-12-31T00:00:00")),
            Err("FormatException"),
        ]
    );
}

#[test]
fn date_percent_escapes_consume_exactly_one_specifier() {
    assert_eq!(
        events(
            r#"
            $d = '2024-01-02'.ToDateTime($null)
            $d.ToString('yyyy%')
            $d.ToString('%%')
            $d.ToString('%dd%yy')
            $d.ToString('%M-%d-%y')
            $d.ToString('yyyy\%')
            "#
        ),
        [
            Err("FormatException"),
            Err("FormatException"),
            Ok(text("222424")),
            Ok(text("1-2-24")),
            Ok(text("2024%")),
        ]
    );
}

#[test]
fn convertible_decimal_preserves_powershell_floating_point_precision() {
    // PowerShell 7.7.1 retains the binary expansion on both IConvertible paths.
    assert_eq!(
        outputs(
            r#"
            (1.1).ToDecimal($null).ToString()
            ([single]1.1).ToDecimal($null).ToString()
            (1.1).ToType([decimal],$null).ToString()
            ([single]1.1).ToType([decimal],$null).ToString()
            "#
        ),
        [
            text("1.1000000000000000888178419700"),
            text("1.10000002384185791015625"),
            text("1.1000000000000000888178419700"),
            text("1.10000002384185791015625"),
        ]
    );
}

#[test]
fn written_dates_follow_the_providers_calendar() {
    assert_eq!(
        outputs(
            r#"
            '20 جمادى الآخرة 1445 بعد الهجرة'.ToDateTime([cultureinfo]'ar-SA').ToString('s')
            '1402 دی 12, سه‌شنبه'.ToDateTime([cultureinfo]'fa-IR').ToString('s')
            '2 มกราคม พ.ศ. 2567'.ToDateTime([cultureinfo]'th-TH').ToString('s')
            '02/01/2567 11:24 ก่อนเที่ยง'.ToDateTime([cultureinfo]'th-TH').ToString('s')
            "#
        ),
        [
            text("2024-01-02T00:00:00"),
            text("2024-01-02T00:00:00"),
            text("2024-01-02T00:00:00"),
            text("2024-01-02T11:24:00"),
        ]
    );
}

#[test]
fn format_string_binding_keeps_utf16_literals_in_aggregate_arguments() {
    assert_eq!(
        events(
            r#"
        $f=[char[]]@(48,0xd800)
        $s=(123).ToString($f)
        $s.Length
        [int]$s[4]
        (123).ToString.Invoke($f,$null)
        (123).ToString([char]0xd800)
        (123).ToString.Invoke([char]88)
        (123).ToString([char]0xd800,$null)
        (123).ToString([System.Management.Automation.Language.NullString]::Value)
        (123).ToString([char]88,$null)
    "#
        ),
        [
            Ok(Value::Int32(5)),
            Ok(Value::Int32(0xd800)),
            Ok(Value::Utf16([49, 50, 51, 32, 0xd800].into())),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Utf16([0xd800].into())),
            Ok(text("123")),
            Ok(text("7B")),
        ]
    );
}

#[test]
fn date_formats_preserve_utf16_units_and_detect_iso_dates_after_trimming() {
    assert_eq!(
        events(
            r#"
            $p=[cultureinfo]'ar-SA'
            $d=' 2024-01-02T03:04:05  '.ToDateTime($p)
            $d.ToString('s')
            $d.ToString('😀')
            $d.ToString('😀'.Substring(0,1))
            $d.ToString('yyyy😀'.Substring(0,5))
            $d.ToString.Invoke('😀yyyy')
            $d.ToString([char]'s',$null)
            $d.ToString([char]'s')
            "#
        ),
        [
            Ok(text("2024-01-02T03:04:05")),
            Ok(text("😀")),
            Err("FormatException"),
            Ok(Value::Utf16([50, 48, 50, 52, 0xd83d].into())),
            Ok(text("😀2024")),
            Ok(text("2024-01-02T03:04:05")),
            Err("MethodArgumentConversionInvalidCastArgument"),
        ]
    );
}

#[test]
fn bound_formatting_errors_follow_the_selected_overload() {
    assert_eq!(
        events(
            r#"
            $p=[cultureinfo]'ar-SA'
            $d='1800-01-01'.ToDateTime($null)
            $d.ToString('Q')
            $d.ToString.Invoke('Q')
            $d.ToString.Invoke('Q',$null)
            $d.ToString.Invoke('d',$p)
            $d.ToString.Invoke($p)
            $d.ToString('d',$p)
            (1).ToString.Invoke('Q')
            (1).ToString.Invoke('Q',$null)
            "#
        ),
        [
            Err("FormatException"),
            Err("DotNetMethodException"),
            Err("DotNetMethodTargetInvocation"),
            Err("DotNetMethodTargetInvocation"),
            Err("DotNetMethodTargetInvocation"),
            Err("ArgumentOutOfRangeException"),
            Err("DotNetMethodException"),
            Err("DotNetMethodTargetInvocation"),
        ]
    );
}

#[test]
fn host_dates_outside_the_clr_range_cannot_index_weekday_tables() {
    use pwsh_runtime::DateTime;
    use pwsh_runtime::DateTimeKind;
    for ticks in [-1_728_000_000_000, -1, DateTime::MAX_TICKS + 1, i64::MAX] {
        assert!(DateTime::new(ticks, DateTimeKind::Unspecified).is_none());
    }
    let mut session = Session::default();
    let method = {
        let mut frame = session.frame();
        let h = frame
            .bind(pwsh_runtime::BoundMember {
                receiver: Value::DateTime(DateTime::new(0, DateTimeKind::Utc).unwrap()),
                operation: pwsh_runtime::Operation::ToString,
            })
            .unwrap();
        frame.retain(Value::Object(h)).unwrap()
    };
    let value = pwsh_engine::invoke_bound(&mut session, &method, &[text("O")])
        .unwrap()
        .unwrap();
    assert_eq!(value.value(), &text("0001-01-01T00:00:00.0000000Z"));
}

#[test]
fn round_trip_dates_preserve_kind_while_clr_equality_uses_ticks() {
    assert_eq!(
        outputs(
            r#"
        $plain='2024-01-02T03:04:05'.ToDateTime($null)
        $local='2024-01-02T03:04:05Z'.ToDateTime($null)
        $plain.Kind.ToString()
        $plain.ToString('O')
        $local.Kind.ToString()
        $local.Kind.GetType().FullName
        $local.ToString('O')
        $local.ToString.Invoke('%K')
        $local.ToString('KK')
        $local.Equals($plain)
        $h=@{}
        $h[$plain]=42
        $h[$local]
        '2024-01-02T03:04:05.1234567+05:30'.ToDateTime($null).ToString('o')
        '2024-01-02T23:59:59-03'.ToDateTime($null).ToString('O')
        '2024-01-02T03:04:05+123'.ToDateTime($null).ToString('O')
        '2024-01-02Z'.ToDateTime($null).ToString('O')
        '2024-01-02gmt'.ToDateTime($null).ToString('O')
        'Tue, 02 Jan 2024 03:04:05 GMT'.ToDateTime($null).ToString('O')
        '0001-01-01T14:00:00+14:00'.ToDateTime($null).ToString('O')
    "#
        ),
        [
            text("Unspecified"),
            text("2024-01-02T03:04:05.0000000"),
            text("Local"),
            text("System.DateTimeKind"),
            text("2024-01-02T03:04:05.0000000+00:00"),
            text("+00:00"),
            text("+00:00+00:00"),
            Value::Boolean(true),
            Value::Int32(42),
            text("2024-01-01T21:34:05.1234567+00:00"),
            text("2024-01-03T02:59:59.0000000+00:00"),
            text("2024-01-02T01:41:05.0000000+00:00"),
            text("2024-01-02T00:00:00.0000000+00:00"),
            text("2024-01-02T00:00:00.0000000+00:00"),
            text("2024-01-02T03:04:05.0000000+00:00"),
            text("0001-01-01T00:00:00.0000000+00:00")
        ]
    );
}

#[test]
fn invalid_offsets_and_out_of_range_dates_cannot_wrap() {
    for s in [
        "2024-01-02TZ",
        "2024-01-02T+02",
        "2024-01-02T03:04:05+14:01",
        "2024-01-02T03:04:05+00:60",
        "2024-01-02T03:04:05+00Z",
        "2024-01-02T03:04:05ZZ",
        "2024-01-02T03:04:05-01:",
        "9999-12-31T23:59:59-00:01",
        "9999-12-31T23:59:59.99999995+01:00",
        "0001-01-01T00:00:00+00:01",
    ] {
        assert_eq!(
            events(&format!("'{s}'.ToDateTime($null)")),
            [Err("FormatException")],
            "{s}"
        );
    }
}

#[test]
fn boolean_conversion_trims_interleaved_whitespace_and_nulls_at_both_ends() {
    assert_eq!(
        events(
            r#"
            "`0 `0true`0 `0".ToBoolean($null)
            "`t`0 `0FaLSe`0 `0`t".ToBoolean($null)
            "tru`0e".ToBoolean($null)
        "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Err("FormatException")
        ]
    );
}

#[test]
fn numeric_dates_consume_weekdays_before_parsing_and_check_them_afterwards() {
    assert_eq!(
        events(
            r#"
            $us = [cultureinfo]'en-US'
            'Tue, 01/02/2024'.ToDateTime($us).ToString('s')
            'Tuesday,   01/02/2024 13:05'.ToDateTime($us).ToString('s')
            'Tue, 2024-01-02T13:05:00'.ToDateTime($us).ToString('s')
            '01/02/2024 Tuesday'.ToDateTime($us).ToString('s')
            'Wed, 01/02/2024'.ToDateTime($us)
        "#
        ),
        [
            Ok(text("2024-01-02T00:00:00")),
            Ok(text("2024-01-02T13:05:00")),
            Ok(text("2024-01-02T13:05:00")),
            Ok(text("2024-01-02T00:00:00")),
            Err("FormatException")
        ]
    );
}
