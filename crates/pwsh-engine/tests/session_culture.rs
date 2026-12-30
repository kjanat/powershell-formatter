use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn outputs(session: &mut Session, script: &str) -> Vec<Value> {
    let mut values = Vec::new();
    assert_eq!(
        run(session, script, |record| {
            values.push(record.value().clone());
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    values
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}

#[test]
fn current_culture_and_explicit_casing_are_independent() {
    let mut session = Session::default();
    session.set_culture("tr-TR");
    assert_eq!(
        outputs(
            &mut session,
            r#"
            [cultureinfo]::CurrentCulture.Name
            [cultureinfo]::CurrentUICulture.Name
            'i'.ToUpper()
            'i'.ToUpper($null)
            'I'.ToLower()
            'i'.ToUpperInvariant()
            'I'.ToLowerInvariant()
            'i'.ToUpper([cultureinfo]'en-US')
            'I'.ToLower([cultureinfo]::InvariantCulture)
            "#,
        ),
        [
            text("tr-TR"),
            text("tr-TR"),
            text("İ"),
            text("İ"),
            text("ı"),
            text("I"),
            text("i"),
            text("I"),
            text("i"),
        ]
    );
}

#[test]
fn turkish_comparison_applies_to_search_comparers_and_hashes() {
    let mut session = Session::default();
    session.set_culture("tr-TR");
    assert_eq!(
        outputs(
            &mut session,
            r#"
            'I'.StartsWith('ı',$true,$null)
            'I'.StartsWith('ı',$true,[cultureinfo]::InvariantCulture)
            'I'.Equals('ı',[StringComparison]::CurrentCultureIgnoreCase)
            'I'.Equals('ı',[StringComparison]::InvariantCultureIgnoreCase)
            'I'.Equals('ı',[StringComparison]::OrdinalIgnoreCase)
            [StringComparer]::CurrentCultureIgnoreCase.Equals('I','ı')
            [StringComparer]::CurrentCultureIgnoreCase.Compare('I','ı')
            "#,
        ),
        [
            Value::Boolean(true),
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Int32(0),
        ]
    );
    let hashes = outputs(
        &mut session,
        r#"
        $comparer = [StringComparer]::CurrentCultureIgnoreCase
        $comparer.GetHashCode('I')
        $comparer.GetHashCode('ı')
    "#,
    );
    assert!(matches!(hashes.as_slice(), [Value::Int32(a), Value::Int32(b)] if a == b));
}

#[test]
fn missing_format_components_fall_back_to_the_session() {
    let mut session = Session::default();
    session.set_culture("tr-TR");
    assert_eq!(
        outputs(
            &mut session,
            r#"
            $us = [cultureinfo]'en-US'
            (1234.5).ToString('N1')
            (1234.5).ToString('N1',[cultureinfo]::InvariantCulture)
            (1234.5).ToString('N1',$us.DateTimeFormat)
            (1234.5).ToString('N1',$us.NumberFormat)
            '1,5'.ToDouble($null)
            '1,5'.ToDouble([cultureinfo]::InvariantCulture)
            $date = [datetime]::new(2024,3,20)
            $date.ToString('d')
            $date.ToString('d',[cultureinfo]::InvariantCulture)
            $date.GetDateTimeFormats([char]'d')[0]
            $date.GetDateTimeFormats([char]'d',$us.NumberFormat)[0]
            $date.GetDateTimeFormats([char]'d',$us.DateTimeFormat)[0]
            $day = [dateonly]::new(2024,3,20)
            $day.ToString()
            [string]$day
            "#,
        ),
        [
            text("1.234,5"),
            text("1,234.5"),
            text("1.234,5"),
            text("1,234.5"),
            Value::Double(1.5),
            Value::Double(15.0),
            text("20.03.2024"),
            text("03/20/2024"),
            text("20.03.2024"),
            text("20.03.2024"),
            text("3/20/2024"),
            text("20.03.2024"),
            text("03/20/2024"),
        ]
    );
}

#[test]
fn nested_session_restores_the_callers_culture() {
    let mut turkish = Session::default();
    let mut english = Session::default();
    turkish.set_culture("tr-TR");
    english.set_culture("en-US");
    assert_eq!(
        outputs(
            &mut english,
            "$t=[timeonly]::new(13,5); $t.ToString(); [string]$t"
        ),
        [text("1:05\u{202f}PM"), text("13:05")]
    );
    let before = pwsh_runtime::current_culture();
    let mut outer = Vec::new();
    assert_eq!(
        run(&mut turkish, "'i'.ToUpper(); (1.5).ToString()", |record| {
            outer.push(record.value().clone());
            assert_eq!(
                outputs(&mut english, "'i'.ToUpper(); (1.5).ToString()"),
                [text("I"), text("1.5")]
            );
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(outer, [text("İ"), text("1,5")]);
    assert_eq!(pwsh_runtime::current_culture(), before);
}

#[test]
fn retained_comparer_keeps_creation_culture_after_session_change() {
    let mut session = Session::default();
    session.set_culture("tr-TR");
    let mut methods = Vec::new();
    assert_eq!(
        run(
            &mut session,
            r#"
            $c=[StringComparer]::CurrentCultureIgnoreCase
            $c.Equals
            $c.Compare
            $c.GetHashCode
            'i'.ToUpper
        "#,
            |record| {
                methods.push(record);
                Continue(())
            }
        )
        .unwrap(),
        Continue(())
    );
    session.set_culture("en-US");
    let mut call = |index: usize, args: &[Value]| {
        pwsh_engine::invoke_bound(&mut session, &methods[index], args)
            .unwrap()
            .unwrap()
            .value()
            .clone()
    };
    let pair = [text("I"), text("ı")];
    assert_eq!(call(0, &pair), Value::Boolean(true));
    assert_eq!(call(1, &pair), Value::Int32(0));
    assert_eq!(call(2, &pair[..1]), call(2, &pair[1..]));
    // A string method with no explicit culture resolves at invocation.
    assert_eq!(call(3, &[]), text("I"));
    assert_eq!(
        outputs(
            &mut session,
            "[StringComparer]::CurrentCultureIgnoreCase.Equals('I','ı')"
        ),
        [Value::Boolean(false)]
    );
}

#[test]
fn static_culture_properties_and_comparer_instances_preserve_identity() {
    let mut session = Session::default();
    session.set_culture("tr-TR");
    assert_eq!(
        outputs(
            &mut session,
            r#"
            $a=[Runtime.Serialization.StreamingContext]::new(1,[cultureinfo]::CurrentCulture)
            $a.Equals([Runtime.Serialization.StreamingContext]::new(1,[cultureinfo]::CurrentCulture))
            $b=[Runtime.Serialization.StreamingContext]::new(1,[cultureinfo]::InvariantCulture)
            $b.Equals([Runtime.Serialization.StreamingContext]::new(1,[cultureinfo]::InvariantCulture))
            $c=[StringComparer]::CurrentCulture
            $d=[Runtime.Serialization.StreamingContext]::new(1,$c)
            $d.Equals([Runtime.Serialization.StreamingContext]::new(1,$c))
            $d.Equals([Runtime.Serialization.StreamingContext]::new(1,[StringComparer]::CurrentCulture))
            $e=[Runtime.Serialization.StreamingContext]::new(1,[StringComparer]::InvariantCulture)
            $e.Equals([Runtime.Serialization.StreamingContext]::new(1,[StringComparer]::InvariantCulture))
        "#
        ),
        [true, true, true, false, true].map(Value::Boolean)
    );
}

#[test]
fn comparer_factories_preserve_explicit_options_in_equality_hashing_and_lookups() {
    let mut session = Session::default();
    session.set_culture("en-US");
    let results = outputs(
        &mut session,
        r#"
        $c=[cultureinfo]'en-US'
        [StringComparer]::Create([cultureinfo]'tr-TR',$true).Equals('I','ı')
        [StringComparer]::Create('tr-TR',[Globalization.CompareOptions]::IgnoreCase).Equals('I','ı')
        [StringComparer]::Create(1055,$true).Equals('I','ı')
        [StringComparer]::FromComparison('OrdinalIgnoreCase').Equals('I','i')
        [StringComparer]::FromComparison([StringComparison]::InvariantCultureIgnoreCase).Equals('I','ı')
        [StringComparer]::Create($c,[Globalization.CompareOptions]::IgnoreNonSpace).Equals('café','cafe')
        [StringComparer]::Create($c,[Globalization.CompareOptions]::IgnoreNonSpace).Equals('café','Cafe')
        [StringComparer]::Create($c,[Globalization.CompareOptions]::IgnoreSymbols).Equals('A$!','A')
        [StringComparer]::Create($c,[Globalization.CompareOptions]::IgnoreWidth).Equals('ａ','a')
        [StringComparer]::Create($c,[Globalization.CompareOptions]::IgnoreKanaType).Equals('か','カ')
        [StringComparer]::Create($c,[Globalization.CompareOptions]::NumericOrdering).Compare('file2','file10')
        $cmp=[StringComparer]::Create($c,[Globalization.CompareOptions]'IgnoreNonSpace,IgnoreCase')
        $cmp.Equals('CAFÉ','cafe')
        $dict=[hashtable]::new($cmp)
        $dict.Add('café',1)
        $dict.Contains('CAFE')
        $cmp.GetHashCode('CAFÉ')
        $cmp.GetHashCode('cafe')
    "#,
    );
    assert_eq!(
        results[..10],
        [true, true, true, true, false, true, false, true, true, true].map(Value::Boolean)
    );
    assert_eq!(
        results[10..13],
        [Value::Int32(-1), Value::Boolean(true), Value::Boolean(true)]
    );
    assert!(matches!(&results[13..], [Value::Int32(a), Value::Int32(b)] if a == b));
}

#[test]
fn comparer_factories_report_overload_and_argument_errors() {
    let mut session = Session::default();
    let mut events = Vec::new();
    assert_eq!(
        pwsh_engine::run_with_streams(
            &mut session,
            r#"
            [StringComparer]::Create('en-US',1)
            [StringComparer]::Create($null,$true)
            [StringComparer]::Create('en-US',[Globalization.CompareOptions]::Ordinal)
            [StringComparer]::Create('en-US',[Globalization.CompareOptions]::OrdinalIgnoreCase)
            [StringComparer]::FromComparison($null)
            [StringComparer]::FromComparison([char]49)
            [StringComparer]::FromComparison(42)
        "#,
            |record| {
                events.push(record.err().unwrap().stream_record().unwrap().0);
                Continue(())
            }
        )
        .unwrap(),
        Continue(())
    );
    assert_eq!(
        events,
        [
            "MethodCountCouldNotFindBest",
            "ArgumentNullException",
            "ArgumentException",
            "ArgumentException",
            "MethodArgumentConversionInvalidCastArgument",
            "MethodArgumentConversionInvalidCastArgument",
            "MethodArgumentConversionInvalidCastArgument",
        ]
    );
}

#[test]
fn native_defaults_follow_the_host_and_ui_override_is_scoped() {
    let mut host = Session::default();
    assert_eq!(host.culture(), pwsh_runtime::host_culture());
    assert_eq!(host.ui_culture(), pwsh_runtime::host_ui_culture());
    let query = "[cultureinfo]::CurrentCulture.Name; [cultureinfo]::CurrentUICulture.Name";
    let defaults = [text(host.culture()), text(host.ui_culture())];
    assert_eq!(outputs(&mut host, query), defaults);

    let mut session = Session::default();
    session.set_culture("tr-TR");
    session.set_ui_culture("nl-be");
    assert_eq!(session.ui_culture(), "nl-BE");
    let expected = [text("tr-TR"), text("nl-BE")];
    assert_eq!(outputs(&mut session, query), expected);
    assert_eq!(outputs(&mut session, "'i'.ToUpper()"), [text("İ")]);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.with_culture(|_| {
            assert_eq!(&*pwsh_runtime::current_ui_culture_info(), "nl-BE");
            assert_eq!(outputs(&mut host, query), defaults);
            assert_eq!(&*pwsh_runtime::current_ui_culture_info(), "nl-BE");
            panic!("unwind through host callback")
        });
    }));
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"unwind through host callback")
    );
    assert_eq!(
        &*pwsh_runtime::current_ui_culture_info(),
        pwsh_runtime::host_ui_culture()
    );
    assert_eq!(outputs(&mut host, query), defaults);
    assert_eq!(outputs(&mut session, query), expected);
    session.set_ui_culture("");
    assert_eq!(outputs(&mut session, query), [text("tr-TR"), text("")]);
}

#[test]
#[cfg(all(unix, not(target_vendor = "apple")))]
fn unix_ui_language_uses_the_messages_locale() {
    if let Ok(expected) = std::env::var("PWSH_TEST_MESSAGE_LOCALE") {
        let mut session = Session::default();
        assert_eq!(
            outputs(
                &mut session,
                "[cultureinfo]::CurrentCulture.Name; [cultureinfo]::CurrentUICulture.Name"
            ),
            [text(&expected), text(&expected)]
        );
        return;
    }
    for (all, expected) in [
        (None, "nl-NL"),
        (Some("fr_CA.UTF-8"), "fr-CA"),
        (Some("en_US_POSIX"), ""),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "unix_ui_language_uses_the_messages_locale"])
            .env("PWSH_TEST_MESSAGE_LOCALE", expected)
            .env("LC_MESSAGES", "nl_NL.UTF-8")
            .env("LC_TIME", "zh_CN.UTF-8")
            .env("LANGUAGE", "en_GB")
            .env("LANG", "tr_TR.UTF-8")
            .env_remove("LC_ALL");
        if let Some(all) = all {
            command.env("LC_ALL", all);
        }
        assert!(command.status().unwrap().success());
    }
}
