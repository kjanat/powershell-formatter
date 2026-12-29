//! Date and culture regressions checked against PowerShell 7.7.1, ICU 72.
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::TimeZone;
use pwsh_runtime::Value;
use pwsh_runtime::ZoneOffset;
use std::ops::ControlFlow::Continue;

fn events(zone: TimeZone, source: &str) -> Vec<Result<Value, &'static str>> {
    let mut session = Session::default();
    session.set_time_zone(zone);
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
    events(TimeZone::default(), source)
        .into_iter()
        .map(Result::unwrap)
        .collect()
}
fn text(s: &str) -> Value {
    Value::String(s.into())
}

#[test]
fn date_components_month_clamping_and_sub_tick_additions() {
    assert_eq!(
        outputs(
            r#"
        $d=[datetime]::new(2024,2,29,12,34,56,123,456,[datetimekind]::Utc).AddTicks(7)
        $d.DayOfYear
        $d.DayOfWeek.ToString()
        $d.TimeOfDay.ToString()
        $d.Microsecond
        $d.get_Nanosecond()
        $d.Date.ToString('O')
        $d.AddYears(1).ToString('O')
        $d.AddMonths.Invoke(-12).ToString('O')
        $d.AddMicroseconds(1.5).ToString('O')
        $d.Add('1:02:03.4').ToString('O')
        $d.Add([timespan]::FromDays(2)).Subtract($d).TotalHours
        $d.Subtract($d.TimeOfDay).Equals($d.Date)
        $d.CompareTo($d.AddTicks(1))
        $d.ToType([datetime],$null).ToString('O')
    "#
        ),
        vec![
            Value::Int32(60),
            text("Thursday"),
            text("12:34:56.1234567"),
            Value::Int32(456),
            Value::Int32(700),
            text("2024-02-29T00:00:00.0000000Z"),
            text("2025-02-28T12:34:56.1234567Z"),
            text("2023-02-28T12:34:56.1234567Z"),
            text("2024-02-29T12:34:56.1234582Z"),
            text("2024-02-29T13:36:59.5234567Z"),
            Value::Double(48.),
            Value::Boolean(true),
            Value::Int32(-1),
            text("2024-02-29T12:34:56.1234567Z")
        ]
    );
}
#[test]
fn calendar_epoch_conversions_and_errors() {
    assert_eq!(
        events(
            TimeZone::default(),
            r#"
        $d=[datetime]::new(2024,2,29,12,34,56,123,456,[datetimekind]::Utc).AddTicks(7)
        $d.ToBinary()
        $d.ToFileTimeUtc()
        [datetime]::new(1899,12,29,6,0,0).ToOADate()
        [datetime]::MinValue.ToOADate()
        [datetime]::new(2,1,1).ToOADate()
        [datetime]::MinValue.ToFileTime()
        [datetime]::MaxValue.AddTicks(1)
        $d.AddYears(10001)
        $d.AddMonths(-120001)
        $d.AddDays(3652058.1)
        $d.Subtract(1)
        $d.ToInt32($null)
        $d.ToInt32.Invoke([cultureinfo]'en-US')
        $d.CompareTo(1)
        $d.GetDateTimeFormats('x')
    "#
        ),
        vec![
            Ok(Value::Int64(5250134087388622471)),
            Ok(Value::Int64(133536836961234567)),
            Ok(Value::Double(-1.25)),
            Ok(Value::Double(0.)),
            Err("OverflowException"),
            Err("ArgumentOutOfRangeException"),
            Err("ArgumentOutOfRangeException"),
            Err("ArgumentOutOfRangeException"),
            Err("ArgumentOutOfRangeException"),
            Err("ArgumentOutOfRangeException"),
            Err("MethodCountCouldNotFindBest"),
            Err("InvalidCastException"),
            Err("DotNetMethodException"),
            Err("ArgumentException"),
            Err("FormatException")
        ]
    );
}

#[test]
fn dates_deconstruct_into_typed_references() {
    assert_eq!(
        outputs(
            r#"
        $d=[datetime]'2024-02-29T12:34:56.1234567'
        $a=0; $b=0; $c=0
        $d.Deconstruct([ref]$a,[ref]$b,[ref]$c)
        $a; $b; $c
        $x=[dateonly]::MinValue; $y=[timeonly]::MinValue
        $d.Deconstruct.Invoke([ref]$x,[ref]$y)
        $x.Year; $y.Hour; $y.Ticks
        [datetime]::new($x,$y).Equals($d)
    "#
        ),
        vec![
            Value::Int32(2024),
            Value::Int32(2),
            Value::Int32(29),
            Value::Int32(2024),
            Value::Int32(12),
            Value::Int64(452961234567),
            Value::Boolean(true)
        ]
    );
}

#[test]
fn all_date_patterns_and_culture_metadata() {
    assert_eq!(
        outputs(
            r#"
        $d=[datetime]::new(2024,2,29,12,34,56)
        $c=[cultureinfo]'en-US'
        $d.GetDateTimeFormats($c).Length
        $d.GetDateTimeFormats([char]'D',$c)[1]
        $d.GetDateTimeFormats.Invoke('d',$c)[2]
        $c.DisplayName
        $c.Parent.Name
        $c.get_CultureTypes().ToString()
        $c.NumberFormat.NumberDecimalSeparator
        $c.GetFormat([globalization.datetimeformatinfo]).ShortDatePattern
        $c.OptionalCalendars.Length
        $c.Calendar.GetType().Name
        $c.LCID
        $c.GetConsoleFallbackUICulture().Name
    "#
        ),
        vec![
            Value::Int32(29),
            text("February 29, 2024"),
            text("2/29/24"),
            text("English (United States)"),
            text("en"),
            text("SpecificCultures"),
            text("."),
            text("M/d/yyyy"),
            Value::Int32(1),
            text("GregorianCalendar"),
            Value::Int32(1033),
            text("en-US")
        ]
    );
}

#[test]
fn culture_cache_and_writable_format_objects() {
    assert_eq!(
        events(
            TimeZone::default(),
            r#"
        $x=[cultureinfo]::GetCultureInfo('fr-FR')
        $y=$x.Clone()
        $en=[cultureinfo]'en-US'
        $x.IsReadOnly; $y.IsReadOnly; $y.UseUserOverride
        $x.NumberFormat.Equals($y.NumberFormat)
        $x.NumberFormat.Equals([cultureinfo]::GetCultureInfo('fr-FR').NumberFormat)
        $x.ClearCachedData()
        $x.NumberFormat.Equals([cultureinfo]::GetCultureInfo('fr-FR').NumberFormat)
        $y.set_NumberFormat.Invoke($en.NumberFormat)
        $y.set_DateTimeFormat($en.DateTimeFormat)
        (12.5).ToString('F1',$x)
        (12.5).ToString('F1',$y)
        [datetime]::new(2024,2,29).ToString('d',$y)
        $x.set_NumberFormat($en.NumberFormat)
        $y.set_DateTimeFormat($null)
    "#
        ),
        vec![
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(text("12,5")),
            Ok(text("12.5")),
            Ok(text("2/29/2024")),
            Err("InvalidOperationException"),
            Err("ArgumentNullException")
        ]
    );
}

#[test]
fn cast_range_is_checked_after_applying_the_host_offset() {
    for (minutes, expected) in [
        (0, Err("FormatException")),
        (60, Ok(text("0001-01-01T00:59:00.0000000+01:00"))),
        (18, Ok(text("0001-01-01T00:17:00.0000000+00:18"))),
    ] {
        assert_eq!(
            events(
                TimeZone::fixed(minutes).unwrap(),
                r#"
            '0001-01-01T00:00:00+00:01'.ToDateTime($null).ToString('O')
            '9999-12-31T23:59:59-00:01'.ToDateTime($null).ToString('O')
        "#
            ),
            vec![expected, Err("FormatException")]
        );
    }
}

#[test]
fn repeated_local_hour_preserves_the_original_instant() {
    // US Eastern fall-back on 2024-11-03 at 06:00 UTC.
    let daylight = ZoneOffset::new(-240, true).unwrap();
    let standard = ZoneOffset::new(-300, false).unwrap();
    let zone = TimeZone::new(daylight, vec![(638662104000000000, standard)]).unwrap();
    assert_eq!(
        events(
            zone,
            r#"
        $a='2024-11-03T05:30:00Z'.ToDateTime($null)
        $b='2024-11-03T06:30:00Z'.ToDateTime($null)
        $a.ToString('O'); $b.ToString('O')
        $a.IsDaylightSavingTime(); $b.IsDaylightSavingTime()
        $a.Equals($b); $a.GetHashCode().Equals($b.GetHashCode())
        $a.ToUniversalTime().ToString('O')
        $b.ToUniversalTime().ToString('O')
    "#
        ),
        vec![
            Ok(text("2024-11-03T01:30:00.0000000-04:00")),
            Ok(text("2024-11-03T01:30:00.0000000-05:00")),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(text("2024-11-03T05:30:00.0000000Z")),
            Ok(text("2024-11-03T06:30:00.0000000Z"))
        ]
    );
}

#[test]
fn duration_binding_and_reference_errors_are_type_sensitive() {
    assert_eq!(
        events(
            TimeZone::default(),
            r#"
        $d=[datetime]::MinValue
        $d.Add(1).Ticks
        $d.Add(1.0).Ticks
        $d.Add('25:03:00').Ticks
        $d.Add(1.5)
        $d.CompareTo.Invoke(1)
        $y=7; $m='abc'; $day=4
        $d.Deconstruct([ref]$y,[ref]$m,[ref]$day)
        $y; $m; $day
        $d.Deconstruct.Invoke([ref]$y,[ref]$m,[ref]$day)
        $y; $m; $day
        [datetime]'abc'
        [timespan]'abc'
    "#
        ),
        vec![
            Ok(Value::Int64(1)),
            Ok(Value::Int64(864000000000)),
            Ok(Value::Int64(21708000000000)),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("DotNetMethodTargetInvocation"),
            Err("PSInvalidCastException"),
            Ok(Value::Int32(7)),
            Ok(text("abc")),
            Ok(Value::Int32(4)),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Int32(7)),
            Ok(text("abc")),
            Ok(Value::Int32(4)),
            Err("InvalidCastParseTargetInvocationWithFormatProvider"),
            Err("InvalidCastParseTargetInvocationWithFormatProvider")
        ]
    );
}

#[test]
fn overloaded_date_constructors_and_optional_calendar_windows() {
    assert_eq!(
        events(
            TimeZone::default(),
            r#"
        [datetime]::new([dateonly]::new(2024,2,29),[timeonly]::MinValue,[datetimekind]::Utc).ToString('O')
        [datetime]::new(2024,2,29,0,1,2,3,4,1).ToString('O')
        [datetime]::new(2024,2,29,0,1,2,'Utc')
        [datetime]::new(2024,2,30)
        [datetime]::new(-1)
        [datetime]::MinValue.GetDateTimeFormats($true)
        [datetime]::MinValue.GetDateTimeFormats([char[]]'d')
        [cultureinfo]::new('he-IL').OptionalCalendars[1].TwoDigitYearMax
    "#
        ),
        vec![
            Ok(text("2024-02-29T00:00:00.0000000Z")),
            Ok(text("2024-02-29T00:01:02.0030040Z")),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentOutOfRangeException"),
            Err("ArgumentOutOfRangeException"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest"),
            Ok(Value::Int32(5790))
        ]
    );
}

#[test]
fn rollover_and_custom_regional_cultures() {
    assert_eq!(
        outputs(
            r#"
        '1999-12-31T23:59:59.9999999Z'.ToDateTime($null).AddTicks(1).ToString('O')
        '1900-02-28T23:59:59.9999999Z'.ToDateTime($null).AddTicks(1).ToString('O')
        '2000-02-28T23:59:59.9999999Z'.ToDateTime($null).AddTicks(1).ToString('O')
        [cultureinfo]::new('fr-ZZ').NumberFormat.NumberDecimalSeparator
        [cultureinfo]::new('zz-ZZ').Parent.Name
        [cultureinfo]::new('en-UK').DateTimeFormat.ShortDatePattern
        [cultureinfo]::new('en-UK').GetConsoleFallbackUICulture().Name
    "#
        ),
        vec![
            text("2000-01-01T00:00:00.0000000+00:00"),
            text("1900-03-01T00:00:00.0000000+00:00"),
            text("2000-02-29T00:00:00.0000000+00:00"),
            text(","),
            text("zz"),
            text("M/d/yyyy"),
            text("")
        ]
    );
}

#[test]
fn byref_binding_precedes_direct_conversion() {
    assert_eq!(
        events(
            TimeZone::default(),
            r#"
        $a='x';$b=0;$c=0
        [datetime]::UnixEpoch.Deconstruct([ref]$a,[ref]$b,0)
        [datetime]::UnixEpoch.Deconstruct.Invoke([ref]$a,[ref]$b,0)
        [datetime]::UnixEpoch.Deconstruct($null,$null)
        $a=[byte[]]@(1)
        [datetime]::UnixEpoch.Deconstruct([ref]$a,[ref]$b)
        [datetime]::UnixEpoch.Deconstruct([ref]$a,[ref]$b,[ref]$c)
    "#
        ),
        vec![
            Err("NonRefArgumentToRefParameterMsg"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest")
        ]
    );
}

#[test]
fn deconstruct_reports_ref_type_and_underlying_conversion_error() {
    let mut session = Session::default();
    let mut errors = Vec::new();
    let state = run_with_streams(
        &mut session,
        r#"
        $a=[char]65
        $b=0
        [datetime]::UnixEpoch.Deconstruct([ref]$a,[ref]$b)
        [datetime]::UnixEpoch.Deconstruct.Invoke([ref]$a,[ref]$b)
        $a=[dateonly]::MinValue
        $b='bad'
        [datetime]::UnixEpoch.Deconstruct.Invoke([ref]$a,[ref]$b)
    "#,
        |event| {
            if let Err(error) = event {
                errors.push(error.stream_record().unwrap());
            }
            Continue(())
        },
    );
    assert_eq!(state.unwrap(), Continue(()));
    assert_eq!(errors.len(), 3);
    assert_eq!(errors[0].0, "PSInvalidCastException");
    assert_eq!(errors[1].0, "MethodArgumentConversionInvalidCastArgument");
    for (_, message) in &errors[..2] {
        assert!(
            message.contains("Invalid cast from 'System.Char' to 'System.DateOnly'."),
            "{message}"
        );
    }
    assert!(errors[1].1.contains("PSReference`1[System.Char]"));
    assert!(errors[2].1.contains(
        r#"argument "1", with value: "System.Management.Automation.PSReference`1[System.String]""#
    ));
    assert!(
        errors[2]
            .1
            .contains("String 'bad' was not recognized as a valid TimeOnly.")
    );
}
