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
fn string_parameters_use_powershell_conversions_for_typed_operands() {
    assert_eq!(
        events(
            r#"
            ''.Insert(0,[int])
            ''.Insert(0,[int[,]])
            ''.Insert(0,[object])
            ''.Insert(0,[stringcomparer]::Ordinal)
            ''.Insert(0,[stringcomparer]::InvariantCultureIgnoreCase)
            ''.Insert(0,'2024-01-02T03:04:05.1234567'.ToDateTime($null))
            ''.Insert(0,'a'.IndexOf.MemberType)
            ''.Insert(0,[System.Management.Automation.PSMemberTypes]::Property)
            [int].ToString()
            $s='foo'.IndexOf.OverloadDefinitions
            $s.Add([int])
            $s.Contains('int')
            $s.Add('2024-01-02'.ToDateTime($null))
            $s.Contains('01/02/2024 00:00:00')
            "#
        ),
        [
            text("int"),
            text("int[,]"),
            text("System.Object"),
            text("System.OrdinalCaseSensitiveComparer"),
            text("System.CultureAwareComparer"),
            text("01/02/2024 03:04:05"),
            text("Method"),
            text("Property"),
            text("System.Int32"),
            boolean(true),
            boolean(true),
        ]
    );
}

#[test]
fn culture_keys_and_string_arguments_use_canonical_names() {
    assert_eq!(
        events(
            r#"
            $h = @{}
            $h.Add([cultureinfo]'en-US',1)
            $h.Contains([cultureinfo]'EN-us')
            $h.Contains([cultureinfo]::GetCultureInfo('en-us'))
            $h.Contains([cultureinfo]::new('EN-US'))
            $h.Contains([cultureinfo]'en-GB')
            ''.Insert(0,[cultureinfo]'en-us')
            ''.Insert(0,[cultureinfo]'ZH-hANS-cn')
            ''.Insert(0,[cultureinfo]'es-419')
            "#
        ),
        [
            boolean(true),
            boolean(true),
            boolean(true),
            boolean(false),
            text("en-US"),
            text("zh-Hans-CN"),
            text("es-419"),
        ]
    );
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

#[test]
fn string_collection_preserves_unpaired_surrogates_for_methods_assignment_and_copy() {
    assert_eq!(
        events(
            r#"
        $s='a'.Substring.OverloadDefinitions
        $s.Clear()
        $x='A😀'.Substring(0,2)
        $z='😀'.Substring(1,1)
        $s.Add($x)
        $s[0].Length
        [int]$s[0][1]
        $s.Insert(0,$z)
        $s.Contains($x)
        $s.IndexOf($z)
        $s.Contains('System.String')
        $s.set_Item(0,[char]0xd800)
        $s.IndexOf([char]0xd800)
        $s[1]=$z
        $s[0].Length
        [int]$s[1][0]
        $s.Remove($x)
        $s.Remove($z)
        $s.Add.Invoke($x)
        $s.IndexOf.Invoke($x)
        $a=[string[]]::new(2)
        $s.CopyTo($a,0)
        [int]$a[0][0]
        $a[1].Length
        $s.Add(($z,$x))
        $s[2].Length
        [int]$s[2][3]
        ([string]$s).Length
        [int]([string]$s)[0]
        $s.Item.InvokeSet($z,0)
        [int]$s[0][0]
    "#
        ),
        [
            number(2),
            number(0xd83d),
            boolean(true),
            number(0),
            boolean(false),
            number(0),
            number(1),
            number(0xde00),
            boolean(false),
            boolean(true),
            number(1),
            number(0xd800),
            number(2),
            number(4),
            number(0xd83d),
            number(9),
            number(0xd800),
            number(0xde00)
        ]
    );
}

#[test]
fn string_collection_distinguishes_empty_strings_from_explicit_nulls() {
    assert_eq!(
        events(
            r#"
        $s='a'.Substring.OverloadDefinitions
        $s.Clear()
        $n=[System.Management.Automation.Language.NullString]::Value
        $s.Add($null)
        $s.Contains('')
        $s.Contains($n)
        $s[0]=$n
        $s.Contains($null)
        $s.Contains($n)
        $s.Remove($n)
    "#
        ),
        [
            boolean(true),
            boolean(false),
            boolean(false),
            boolean(true),
            boolean(true)
        ]
    );
}

#[test]
fn array_list_sort_and_binary_search_compare_raw_utf16_code_units() {
    assert_eq!(
        events(
            r#"
        $a=([ordered]@{}).Keys.SyncRoot
        $x='😀'.Substring(0,1)
        $y='😀'.Substring(1,1)
        $null=$a.Add($x)
        $null=$a.Add('a')
        $null=$a.Add($y)
        $a.Sort([StringComparer]::Ordinal)
        $a.BinarySearch($x,[StringComparer]::Ordinal)
        $a.BinarySearch($y,[StringComparer]::Ordinal)
        $a.BinarySearch('A',[StringComparer]::OrdinalIgnoreCase)
        [int]$a[1][0]
        [int]$a[2][0]
        $x.Equals($y,[StringComparison]::InvariantCulture)
        $x.CompareTo('�')
    "#
        ),
        [
            number(1),
            number(2),
            number(0),
            number(0xd83d),
            number(0xde00),
            boolean(false),
            number(-1)
        ]
    );
}

#[test]
fn replace_and_insert_validate_explicit_clr_nulls_by_parameter() {
    assert_eq!(
        events(
            r#"
        $n=[System.Management.Automation.Language.NullString]::Value
        'abc'.Replace('a',$n)
        'abc'.Replace.Invoke('B',$n,[StringComparison]::OrdinalIgnoreCase)
        'abc'.Replace($n,'a')
        'abc'.Replace.Invoke($n,'a')
        'abc'.Insert(0,$n)
        'abc'.Insert.Invoke(1,$n)
        'abc'.Replace([char]'a',$n)
        'abc'.Replace($n,'a',42)
        'abc'.Replace($n,$null)
        'a97b'.Replace(97,$n)
        'abc'.CompareTo($n)
        'abc'.Insert(0,$null)
    "#
        ),
        [
            text("bc"),
            text("ac"),
            Err("ArgumentNullException"),
            Err("DotNetMethodException"),
            Err("ArgumentNullException"),
            Err("DotNetMethodException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentNullException"),
            text("ab"),
            number(1),
            text("abc")
        ]
    );
}

#[test]
fn ignorable_scalars_do_not_shift_width_or_kana_positions() {
    for mode in ["InvariantCulture", "InvariantCultureIgnoreCase"] {
        for code in [0x00ad, 0, 0x200b, 0xfe0f, 0x2060, 0x034f] {
            assert_eq!(
                events(&format!(
                    r#"
                    $mode=[StringComparison]::{mode}
                    $s='x'+[char]{code}+'ａカ'
                    $s.Equals('xａカ',$mode)
                    $s.IndexOf('xａカ',$mode)
                    $s.Replace('xａカ','!',$mode)
                    $s.Equals('xaカ',$mode)
                    $s.Equals('xａか',$mode)
                    $s.Equals('xａカ',[StringComparison]::Ordinal)
                    "#
                )),
                [
                    boolean(true),
                    number(0),
                    text("!"),
                    boolean(false),
                    boolean(false),
                    boolean(false)
                ],
                "{mode} U+{code:04X}"
            );
        }
    }
}

#[test]
fn canonical_width_and_kana_positions_preserve_original_utf16_match_ranges() {
    assert_eq!(
        events(
            r#"
        $mode=[StringComparison]::InvariantCulture
        'éａ'.Equals('éａ',$mode)
        'éカ'.Equals('éカ',$mode)
        'éカ'.Equals('éか',[StringComparison]::InvariantCultureIgnoreCase)
        'éａ'.Equals('éa',[StringComparison]::InvariantCultureIgnoreCase)
        '😀éａéａ'.IndexOf('éａ',$mode)
        '😀éａéａ'.LastIndexOf('éａ',$mode)
        '😀éａéａ'.Replace('éａ','!',$mode)
        'XéカZ'.Replace('éカ','X',$mode)
    "#
        ),
        [
            boolean(true),
            boolean(true),
            boolean(false),
            boolean(false),
            number(2),
            number(5),
            text("😀!!"),
            text("XXZ")
        ]
    );
}

#[test]
fn collection_writes_and_searches_share_the_callers_output_separator() {
    assert_eq!(
        events(
            r#"
        $s='a'.Substring.OverloadDefinitions
        $s.Clear()
        $x='a','b'
        $OFS='|'
        $s.Add($x)
        $s[0]
        $s.Contains('a|b')
        $s.Insert(0,$x)
        $s[0]
        $s.set_Item(0,$x)
        $s[0]
        $s[0]=$x
        $s[0]
        $s.Contains($x)
        $s.IndexOf($x)
        $s.Remove($x)
        $OFS=':'
        $s.Item.InvokeSet($x,0)
        $s[0]
        $s.IndexOf('a|b')
        $a=[string[]]::new(1)
        $a[0]=$x
        $a[0]
    "#
        ),
        [
            text("a|b"),
            boolean(true),
            text("a|b"),
            text("a|b"),
            text("a|b"),
            boolean(true),
            number(0),
            boolean(true),
            text("a:b"),
            number(-1),
            text("a:b")
        ]
    );
}

#[test]
fn bound_methods_read_the_active_separator_after_scope_and_reference_changes() {
    assert_eq!(
        events(
            r#"
        $s='a'.Substring.OverloadDefinitions
        $s.Clear()
        $x='a','b'
        $OFS='|'
        $insert='X'.Insert
        function F {
            $OFS='*'
            $s.Add($x)
            $insert.Invoke(1,$x)
            'a'
            'b'
        }
        $s.Add('')
        $s[0]=F
        $s[1]
        $s[0]
        $insert.Invoke(1,$x)
        $r=[ref]$OFS
        $r.Value=':'
        $s[0]=$x
        $s[0]
        $s.Add($x)
        $s[2]
        $insert.Invoke(1,$x)
        [string]$x
    "#
        ),
        [
            text("a*b"),
            text("Xa*b|a|b"),
            text("Xa|b"),
            text("a:b"),
            text("a:b"),
            text("Xa:b"),
            text("a:b")
        ]
    );
}

#[test]
fn string_overloads_and_numeric_formats_bind_aggregate_arguments_with_ofs() {
    assert_eq!(
        events(
            r#"
        $x='a','b'
        $OFS='|'
        'abc'.Insert(1,$x)
        'abc'.Insert.Invoke(1,$x)
        'X'.Replace('X',$x)
        'a|b'.Equals($x,4)
        'a|b'.Contains($x)
        'a|b'.StartsWith($x)
        'a|b'.IndexOf($x)
        $f=[char[]]@(48,65)
        (12).ToString($f)
        (12).ToString.Invoke($f,$null)
    "#
        ),
        [
            text("aa|bbc"),
            text("aa|bbc"),
            text("a|b"),
            boolean(true),
            boolean(true),
            boolean(true),
            number(0),
            text("12|A"),
            text("12|A")
        ]
    );
}

#[test]
fn output_separator_preserves_surrogates_empty_strings_and_object_text() {
    assert_eq!(
        events(
            r#"
        $s='a'.Substring.OverloadDefinitions
        $s.Clear()
        $x='a','b'
        $OFS=[char]0xd800
        $s.Add($x)
        $s[0].Length
        [int]$s[0][1]
        [int]([string]$x)[1]
        $OFS=''
        $s.Add($x)
        $s[1]
        $OFS=$null
        $s.Add($x)
        $s[2]
        $OFS=89
        [string]$x
        $OFS=1,2
        [string]$x
        $OFS=[System.Management.Automation.Language.NullString]::Value
        [string]$x
        [string]$s
        [string]@('','')
    "#
        ),
        [
            number(3),
            number(0xd800),
            number(0xd800),
            text("ab"),
            text("a b"),
            text("a89b"),
            text("aSystem.Object[]b"),
            text("System.Object[]"),
            text("System.Collections.ObjectModel.Collection`1[System.String]"),
            text("")
        ]
    );
}

#[test]
fn pipeline_consumers_use_their_own_separator_while_a_producer_is_suspended() {
    assert_eq!(
        events(
            r#"
        $x='a','b'
        $OFS='|'
        function Nested {
            $OFS='='
            'first'
            'second'
        }
        Nested | ForEach-Object { '-'.Insert(1,$x) }
        [string]$x
    "#
        ),
        [text("-a|b"), text("-a|b"), text("a|b")]
    );
}

#[test]
fn string_members_honor_cast_constraints_and_variadic_element_types() {
    assert_eq!(
        events(
            r#"
        $c = [char]'a'
        'ab'.Replace('ab',[char]'c')
        'ab'.Replace.Invoke('ab',[char]'c')
        'ab'.Replace('ab',$c)
        'ab'.Split([char]'a',$null).Length
        'ab'.Split($c,$null).Length
        'ab'.Split.Invoke([char]'a',$null).Length
        'aen-USb'.Split([cultureinfo]'en-US')
        'abc'.Trim([int[]](97,99))
        'abc'.Trim('a',[Text.Rune]::new(98))
        'abc'.Trim('a','xy')
        'abc'.Replace([Text.Rune]::new(97),128512)
        'abc'.Replace([Text.Rune]::new(97),-1)
        'abc'.ToString([cultureinfo]::InvariantCulture.NumberFormat)
        'abc'.ToString($true)
        'abcdef'.Substring([StringComparison]::Ordinal)
        "#
        ),
        [
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("c"),
            text("a"),
            number(0),
            number(2),
            number(2),
            text("a"),
            text("b"),
            text("b"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("😀bc"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("abc"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("ef")
        ]
    )
}

#[test]
fn retained_methods_validate_typed_enum_arguments_after_binding() {
    let mut session = Session::default();
    let mut methods = Vec::new();
    assert_eq!(
        pwsh_engine::run(
            &mut session,
            "'a'.Equals; 'a'.Split; 'a'.Normalize",
            |method| {
                methods.push(method);
                Continue(())
            }
        )
        .unwrap(),
        Continue(())
    );
    session.collect();
    let a = Value::String("a".into());
    // Hosts cannot create an invalid comparison or unknown option bits.
    // A zero-initialized normalization form remains observable on CLR arrays.
    assert!(pwsh_runtime::enums::StringComparison::try_from(8).is_err());
    assert!(pwsh_runtime::enums::StringSplitOptions::try_from(-1).is_err());
    for (method, arg, raw, parameter) in [
        (&methods[0], a.clone(), 8, "comparisonType"),
        (&methods[1], Value::String(",".into()), -1, "options"),
    ] {
        let bag = {
            let mut frame = session.frame();
            let handle = frame.dictionary(pwsh_runtime::Order::Unordered);
            frame
                .set_key(handle, Value::String("value__".into()), Value::Int32(raw))
                .unwrap();
            frame.retain(Value::Object(handle)).unwrap()
        };
        let (id, message) =
            pwsh_engine::invoke_bound(&mut session, method, &[arg, bag.value().clone()])
                .unwrap_err()
                .stream_record()
                .unwrap();
        assert_eq!(id, "DotNetMethodException");
        assert!(
            message.contains(&format!("(Parameter '{parameter}')")),
            "{message}"
        );
    }
    let zero = Value::default_for("Text.NormalizationForm").unwrap();
    let (id, message) = pwsh_engine::invoke_bound(&mut session, &methods[2], &[zero])
        .unwrap_err()
        .stream_record()
        .unwrap();
    assert_eq!(id, "DotNetMethodException");
    assert!(
        message.contains("(Parameter 'normalizationForm')"),
        "{message}"
    );
    let error = pwsh_engine::invoke_bound(&mut session, &methods[0], &[a.clone(), Value::Int32(8)])
        .unwrap_err();
    assert_eq!(
        error.stream_record().unwrap().0,
        "MethodArgumentConversionInvalidCastArgument"
    );
    let result = pwsh_engine::invoke_bound(
        &mut session,
        &methods[0],
        &[
            a,
            Value::from(pwsh_runtime::enums::StringComparison::Ordinal),
        ],
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.value(), &Value::Boolean(true));
}

#[test]
fn comparison_modes_convert_collections_names_and_underlying_enum_values() {
    assert_eq!(
        events(
            r#"
        'ABC'.Equals('abc',[int[]](1,4))
        'ABC'.Equals('abc',[int[]](2,4))
        'ABC'.Equals('abc',[char[]]'1')
        'ABC'.Equals('abc','OrdinalI')
        'ABC'.Equals('abc','Ord')
        'ABC'.Equals('abc','1,2')
        'ABC'.Equals('abc',[StringSplitOptions]::RemoveEmptyEntries)
        'ABC'.Equals('abc',[StringSplitOptions]::TrimEntries)
        'ABC'.Equals('abc',@{value__=1})
        'ABC'.Equals('abc',@{value__=8})
        'ABC'.Equals('abc',@{unknown=0})
        'ABC'.Equals('abc',[Text.Rune]::new(1))
        'ABC'.Trim(@{})
        'ABC'.Trim(@{Value=97})
        'ABC'.IndexOf([char[]]'B')
    "#
        ),
        [
            boolean(true),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            boolean(true),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            boolean(true),
            boolean(false),
            boolean(true),
            Err("ArgumentException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodCountCouldNotFindBest"),
            text("ABC"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            number(1)
        ]
    );
}

#[test]
fn string_addition_preserves_utf16_and_uses_the_active_separator() {
    assert_eq!(
        events(
            r#"
            ('x'+[char]0xAD+'ａ').Equals('xａ',[StringComparison]::InvariantCulture)
            'x'+[char]0xD83D+[char]0xDE00
            [char]65+1
            'x'+$null
            'x'+[Management.Automation.Language.NullString]::Value
            $OFS=':'
            'x'+(1,2)
            ('x'+[char]0xD800).Length
        "#
        ),
        [
            boolean(true),
            text("x😀"),
            text("A1"),
            text("x"),
            text("x"),
            text("x1:2"),
            number(2)
        ]
    );
}

#[test]
fn recycled_text_buffers_keep_retained_results_and_utf16_indices_intact() {
    assert_eq!(
        events(
            r#"
            $s = '0123456789ABCDEFGHIJ💡klmnopqrst'
            $keep = $s.Substring(0,21)
            $s.Replace('0123456789abcdefghij','abcdefghijklmnopqrst',[StringComparison]::OrdinalIgnoreCase)
            $s.Insert(22,'ABCDEFGHIJKLMNOPQRST').IndexOf('klmnopqrst',[StringComparison]::Ordinal)
            $keep.Length
            $keep[20]
            [char]$keep.Substring(20)
            $keep.Substring(0,20)
        "#
        ),
        [
            text("abcdefghijklmnopqrst💡klmnopqrst"),
            number(42),
            number(21),
            Ok(Value::Char(0xd83d)),
            Ok(Value::Char(0xd83d)),
            text("0123456789ABCDEFGHIJ"),
        ]
    );
}

#[test]
fn raw_utf16_cursors_and_copy_keep_surrogates_until_rune_decoding() {
    assert_eq!(
        events(
            r#"
            $s = '💡a💡'.Substring(1)
            $chars = $s.GetEnumerator()
            $runes = $s.EnumerateRunes()
            $dest = [char[]]::new(4)
            $s.TryCopyTo($dest)
            $dest[0]
            $dest[3]
            $s = 'reassigned'
            $chars.MoveNext()
            $chars.Current
            $runes.MoveNext()
            $runes.Current.Value
            $runes.MoveNext()
            $runes.Current.Value
            $runes.MoveNext()
            $runes.Current.Value
            $runes.MoveNext()
        "#
        ),
        [
            boolean(true),
            Ok(Value::Char(0xdca1)),
            Ok(Value::Char(0xdca1)),
            boolean(true),
            Ok(Value::Char(0xdca1)),
            boolean(true),
            number(0xfffd),
            boolean(true),
            number(97),
            boolean(true),
            number(0x1f4a1),
            boolean(false),
        ]
    );
}
