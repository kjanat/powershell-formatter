use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

type Record = Result<Value, &'static str>;

fn events(source: &str) -> Vec<Record> {
    let mut session = Session::default();
    let mut records = Vec::new();
    let state = run_with_streams(&mut session, source, |event| {
        records.push(
            event
                .map(|r| r.value().clone())
                .map_err(|e| e.stream_record().unwrap().0),
        );
        Continue(())
    })
    .unwrap();
    assert_eq!(state, Continue(()));
    assert_eq!(session.live_objects(), 0);
    records
}

fn text(s: &str) -> Record {
    Ok(Value::String(s.into()))
}
fn number(n: i32) -> Record {
    Ok(Value::Int32(n))
}
fn boolean(b: bool) -> Record {
    Ok(Value::Boolean(b))
}

#[test]
fn bounded_search_uses_utf16_and_distinguishes_character_overloads() {
    assert_eq!(
        events(
            r#"
        $s='😀aB😀ab'
        $s.IndexOf('ab',1,7,5)
        $s.LastIndexOf('AB',6,6,'OrdinalIgnoreCase')
        $s.IndexOfAny('bB',2,3)
        $s.LastIndexOfAny([char[]]'aB',5,4)
        $s.IndexOf('ab',0,2)
        $s.IndexOf([char]0xde00)
        $s.LastIndexOf('',1)
        $s.LastIndexOf('a',8)
        $s.LastIndexOf([char]'a',8)
        $s.IndexOf('a',-1)
        $s.IndexOfAny($null)
        $s.IndexOf.Invoke('ab',0,8,'Ordinal')
    "#
        ),
        [
            number(2),
            number(2),
            number(3),
            number(3),
            number(-1),
            number(1),
            number(2),
            number(6),
            Err("ArgumentOutOfRangeException"),
            Err("ArgumentOutOfRangeException"),
            Err("ArgumentNullException"),
            number(6)
        ]
    );
}

#[test]
fn split_and_trim_bind_strings_char_arrays_counts_and_options() {
    assert_eq!(
        events(
            r#"
        '  a ,, , b , c '.Split(',',2,'RemoveEmptyEntries, TrimEntries')
        'a--b=c'.Split([string[]]('--','='),4,'None')
        'a,,b'.Split([char]',',2)
        'a,b-c'.Split([char[]]',-')
        'a,b-c'.Split([char]',',[char]'-')
        ' a  b '.Split($null)
        'a,b'.Split(',',0)
        'a,b'.Split(',',-1)
        'a,b'.Split(',','TrimEntries')
        'a,b'.Split(',',3,7)
        ' ab '.Trim()
        'zzyx'.TrimStart('yz')
        'axyz'.TrimEnd('z','y')
    "#
        ),
        [
            text("a"),
            text("b , c"),
            text("a"),
            text("b"),
            text("c"),
            text("a"),
            text(",b"),
            text("a"),
            text("b"),
            text("c"),
            text("a"),
            text("b"),
            text("c"),
            text(""),
            text("a"),
            text(""),
            text("b"),
            text(""),
            Err("ArgumentOutOfRangeException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("ab"),
            text("x"),
            text("ax")
        ]
    );
}

#[test]
fn comparison_modes_normalization_and_hash_agree() {
    assert_eq!(
        events(
            r#"
        $s='éclair'
        $s.StartsWith('é')
        $s.Contains('é')
        $s.IndexOf('é')
        $s.IsNormalized()
        $s.Normalize().IsNormalized()
        $s.Normalize().Normalize('FormD').Equals($s)
        'ﬀ'.Normalize('FormKC')
        $s.Replace('é','E','InvariantCulture')
        'I'.Equals('i','OrdinalIgnoreCase')
        'I'.Equals('i','Ordinal')
        'I'.StartsWith('ı',$true,'tr-TR')
        'I'.EndsWith('i',$true,'en-US')
        'iI'.ToUpper('tr-TR')
        'iI'.ToLower('tr-TR')
        'ßıſ'.ToUpperInvariant()
        'ßıſ'.ToUpperOrdinal()
        'abc'.CompareTo('abd')
        'abc'.CompareTo(123)
        'abc'.GetHashCode(5).Equals('ABC'.GetHashCode('OrdinalIgnoreCase'))
        'a'.Normalize('WrongForm')
        'abc'.Equals('ABC',8)
    "#
        ),
        [
            boolean(true),
            boolean(false),
            number(0),
            boolean(false),
            boolean(true),
            boolean(true),
            text("ff"),
            text("Eclair"),
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(true),
            text("İI"),
            text("iı"),
            text("ßıS"),
            text("ßıſ"),
            number(-1),
            Err("ArgumentException"),
            boolean(true),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument")
        ]
    );
}

#[test]
fn editing_copying_and_invalid_sequences_preserve_utf16_code_units() {
    assert_eq!(
        events(
            r#"
        $s='😀!'
        $high=$s.Substring(0,1)
        $low=$s.Substring(1,1)
        $high.ToCharArray()
        $low.Chars(0)
        $high.Equals($low)
        $high.Equals($s.Substring(0,1))
        $high.Insert(1,$low)
        $high.Normalize()
        $s.ToCharArray(1,1)
        $dest=[char[]]'abcd'
        $s.CopyTo.Invoke(0,$dest,1,2)
        $s.CopyTo(1,$dest,3,2)
        $dest
        $s.PadLeft(5,'.')
        $s.PadRight(4)
        $s.Remove(0,2)
        $s.Remove(2)
        $s.Insert(2,'x')
        $s.Remove(-1,1)
        $s.Substring.Invoke(6)
    "#
        ),
        [
            Ok(Value::Char(0xd83d)),
            Ok(Value::Char(0xde00)),
            boolean(false),
            boolean(true),
            text("😀"),
            Err("ArgumentException"),
            Ok(Value::Char(0xde00)),
            Err("ArgumentOutOfRangeException"),
            Ok(Value::Char(97)),
            Ok(Value::Char(0xd83d)),
            Ok(Value::Char(0xde00)),
            Ok(Value::Char(100)),
            text("..😀!"),
            text("😀! "),
            text("!"),
            text("😀"),
            text("😀x!"),
            Err("ArgumentOutOfRangeException"),
            Err("DotNetMethodException")
        ]
    );
}

#[test]
fn replacement_handles_overlaps_empty_values_and_all_line_endings() {
    assert_eq!(
        events(
            r#"
        'aaAaA'.Replace('aa','x',5)
        'aaAaA'.Replace('aa','x',$true,'en-US')
        'aaAaA'.Replace([char]'a',[char]'z')
        'abc'.Replace('b',$null)
        'abc'.Replace('','x')
        "a`r`nb`rc`nd`fe`vf".ReplaceLineEndings('|')
        'ab'.Clone()
    "#
        ),
        [
            text("xxA"),
            text("xxA"),
            text("zzAzA"),
            text("ac"),
            Err("ArgumentException"),
            text("a|b|c|d|e\u{b}f"),
            text("ab")
        ]
    );
}

#[test]
fn typed_options_and_runes_select_their_overloads() {
    assert_eq!(
        events(
            r#"
        'abAb'.IndexOf('A',[StringComparison]::OrdinalIgnoreCase)
        'abAb'.LastIndexOf('a',3,[StringComparison]::OrdinalIgnoreCase)
        'abAb'.IndexOf('a','OrdinalIgnoreCase')
        'a,,b'.Split(',',[StringSplitOptions]::RemoveEmptyEntries)
        $r=[System.Text.Rune]::new(0x1f600)
        '😀a😀'.Trim($r)
        'a😀b'.IndexOf($r)
        'a😀b'.Split($r)
        'a😀b'.Replace($r,[System.Text.Rune]::new(120))
        'i'.ToUpper([cultureinfo]'tr-TR')
    "#
        ),
        [
            number(0),
            number(2),
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("a"),
            text("b"),
            text("a"),
            number(1),
            text("a"),
            text("b"),
            text("axb"),
            text("İ")
        ]
    );
}

#[test]
fn culture_search_preserves_width_kana_and_the_extent_of_matches() {
    assert_eq!(
        events(
            r#"
        'İ'.StartsWith('i',$true,'tr-TR')
        'İzmir'.Replace('i','x',$true,'tr-TR')
        'ﬃ'.Contains('ffi',1)
        'a'.Equals('ａ',1)
        'カ'.Equals('か',1)
        'é'.IndexOf('e')
        'abc'.Contains($true)
        'abc'.Contains(97.1)
        'a'.PadLeft(2,$true)
    "#
        ),
        [
            boolean(true),
            text("xzmxr"),
            boolean(true),
            boolean(false),
            boolean(false),
            number(-1),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument")
        ]
    );
}

#[test]
fn char_array_conversion_reports_the_array_parameter_and_element_error() {
    let mut session = Session::default();
    let mut failures = Vec::new();
    let state = run_with_streams(
        &mut session,
        r#"
        'abc'.IndexOfAny([string[]]('a','bc'))
        'abc'.CopyTo.Invoke(0,$true,0,1)
    "#,
        |event| {
            let error = event.unwrap_err();
            failures.push(error.stream_record().unwrap());
            Continue(())
        },
    )
    .unwrap();
    assert_eq!(state, Continue(()));
    assert_eq!(failures.len(), 2);
    for (id, _) in &failures {
        assert_eq!(*id, "MethodArgumentConversionInvalidCastArgument");
    }
    assert_eq!(
        failures[0].1,
        r#"Cannot convert argument "anyOf", with value: "System.String[]", for "IndexOfAny" to type "System.Char[]": "Cannot convert value "bc" to type "System.Char". Error: "String must be exactly one character long."""#
    );
    assert_eq!(
        failures[1].1,
        r#"Cannot convert argument "1", with value: "True", for "CopyTo" to type "System.Char[]": "Cannot convert value "True" to type "System.Char[]". Error: "Invalid cast from 'System.Boolean' to 'System.Char[]'."""#
    );
}

#[test]
fn equals_distinguishes_null_object_string_conversion_and_explicit_clr_null() {
    assert_eq!(
        events(
            r#"
        $n=[System.Management.Automation.Language.NullString]::Value
        $m=[StringComparison]::Ordinal
        ''.Equals($null)
        ''.Equals($null,$m)
        ''.Equals.Invoke($null,$m)
        ''.Equals($n,$m)
        ''.Equals.Invoke($n,$m)
        ''.Equals($n,42)
        $n.GetType().FullName
        $n.ToString()
        [string]$n
        'a'.StartsWith($n,42)
        'a'.StartsWith($n)
    "#
        ),
        [
            boolean(false),
            boolean(true),
            boolean(true),
            boolean(false),
            boolean(false),
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("System.Management.Automation.Language.NullString"),
            Ok(Value::Null),
            Ok(Value::Null),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentNullException")
        ]
    );
}
