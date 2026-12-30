use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn events(source: &str) -> Vec<Result<Value, &'static str>> {
    let mut session = Session::default();
    let mut result = Vec::new();
    let state = run_with_streams(&mut session, source, |event| {
        result.push(
            event
                .map(|value| value.value().clone())
                .map_err(|error| error.stream_record().unwrap().0),
        );
        Continue(())
    })
    .unwrap();
    assert_eq!(state, Continue(()));
    assert_eq!(session.live_objects(), 0);
    result
}

#[test]
fn invoke_expands_only_arrays_assignable_to_the_object_parameter_array() {
    assert_eq!(
        events(
            r#"
            $part='south'.Substring
            $part.Invoke('2')
            $part.Invoke([long]3)
            $part.Invoke([string[]]('1','2'))
            $part.Invoke([int[]](1,2))
            $part.Invoke($null)
            $part.Invoke(1,'invalid')
            $part.Invoke((2,2))
        "#
        ),
        [
            Ok(Value::String("uth".into())),
            Ok(Value::String("th".into())),
            Ok(Value::String("ou".into())),
            Err("MethodCountCouldNotFindBest"),
            Err("PSArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::String("ut".into())),
        ]
    );
}

#[test]
fn wrong_arity_and_invalid_property_operations_are_recoverable() {
    assert_eq!(
        events(
            r#"
            'abc'.Contains.Invoke()
            @{}.ToString($null)
            'abc'.Chars.Invoke()
            'abc'.Chars.InvokeSet(8,1)
            'abc'.Chars.Invoke('1')
            'abc'.Chars(4)
            'abc'.get_Chars.Invoke(4)
            'abc'.Substring.Invoke(9)
            19
        "#
        ),
        [
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest"),
            Err("GetValueInvocationException"),
            Err("SetValueInvocationException"),
            Ok(Value::Char(98)),
            Err("ExceptionWhenGetting"),
            Err("DotNetMethodException"),
            Err("DotNetMethodException"),
            Ok(Value::Int32(19))
        ]
    );
}

#[test]
fn synthesized_accessors_use_captured_rank_and_element_type() {
    assert_eq!(
        events(
            r#"
            $a=[int[,]]::new(1,2)
            $set=$a.Set
            $get=$a.Get
            $read=$a.GetValue
            $write=$a.SetValue
            $a=$null
            $set.Invoke(0,1,'41')
            $get.Invoke(0,1)
            $set.Invoke(0,42)
            $set.Invoke(0,-1,42)
            $set.Invoke(0,1,'bad')
            $write.Invoke('42',0,1)
            $read.Invoke([int[]](0,1))
            $write.Invoke([byte]43,0,1)
            $get.Invoke(0,1)
        "#
        ),
        [
            Ok(Value::Int32(41)),
            Err("MethodCountCouldNotFindBest"),
            Err("DotNetMethodException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("DotNetMethodException"),
            Ok(Value::Int32(41)),
            Ok(Value::Int32(43)),
        ]
    );
}

#[test]
fn array_indexer_setters_preserve_original_on_failure() {
    assert_eq!(
        events(
            r#"
            $a=[int[]](1,2)
            $item=$a.Item
            $item.InvokeSet('7',0)
            $item.Invoke(0)
            $item.InvokeSet(7,'0')
            $item.Invoke(-1)
            $a.GetValue(0,1)
            $a.GetLength(2)
            $a[0]
        "#
        ),
        [
            Err("SetValueInvocationException"),
            Ok(Value::Int32(1)),
            Err("GetValueInvocationException"),
            Err("ArgumentException"),
            Err("IndexOutOfRangeException"),
            Ok(Value::Int32(7)),
        ]
    );
}

#[test]
fn narrow_element_overflow_and_wide_indices_are_recoverable() {
    assert_eq!(
        events(
            r#"
            $bytes=[byte[]](9,8)
            $bytes.Set.Invoke(1,256)
            $bytes.GetValue(99999999999L)
            $bytes.GetValue($null)
            $bytes.Get(1)
            'abc'.Contains.Invoke(97)
            'abc'.IndexOf.Invoke([char]'b')
        "#
        ),
        [
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentOutOfRangeException"),
            Err("MethodCountCouldNotFindBest"),
            Ok(Value::Byte(8)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(1))
        ]
    );
}

#[test]
fn rectangular_search_reports_clr_rank_errors_and_continues() {
    assert_eq!(
        events(
            "$a=[int[,]]::new(1,1); $a.Contains(0); $a.IndexOf(0); $a.Contains.Invoke(0); $a.IndexOf.Invoke(0); 42"
        ),
        [
            Err("RankException"),
            Err("RankException"),
            Err("DotNetMethodException"),
            Err("DotNetMethodException"),
            Ok(Value::Int32(42))
        ]
    );
}

#[test]
fn enumeration_flattens_each_member_result_once() {
    assert_eq!(
        events("$rows=@(@{x=1,2},@{x=3,4}); $rows.x.Count; $rows.x[2]; $rows.x | % { $_ * 2 }"),
        [4, 3, 2, 4, 6, 8].map(|n| Ok(Value::Int32(n)))
    );
    assert_eq!(
        events("$rows=@(@{x=1,$null},@{y=2},@{x=3,4}); $rows.x"),
        [
            Ok(Value::Int32(1)),
            Ok(Value::Null),
            Ok(Value::Int32(3)),
            Ok(Value::Int32(4))
        ]
    );
}

#[test]
fn cursors_advance_live_arrays_and_isolate_cloned_positions() {
    assert_eq!(
        events(
            "$a=1,2,3;$e=$a.GetEnumerator();$e.MoveNext();$a[0]=77;$e.Current; $f=$e.Clone(); $e; $e.MoveNext(); $f.MoveNext(); $f.get_Current();$f.Reset();$f.MoveNext();$f.Current"
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(77)),
            Ok(Value::Int32(2)),
            Ok(Value::Int32(3)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(2)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(77))
        ]
    );
    assert_eq!(
        events("$h=@{a=3};$e=$h.GetEnumerator();$h.a=4;$e.MoveNext();$e.Reset();42"),
        [
            Err("InvalidOperationException"),
            Err("InvalidOperationException"),
            Ok(Value::Int32(42))
        ]
    );
}

#[test]
fn rune_and_char_enumerators_keep_distinct_dispose_and_utf16_semantics() {
    assert_eq!(
        events(
            "$e='😀b'.EnumerateRunes(); $e.MoveNext();$e.Current.Value; $e.Current.Utf16SequenceLength; $e.Dispose();$e.MoveNext();$e.Current.Value; $c='😀'.GetEnumerator();$c.MoveNext();$c.Current; $c.Dispose();$c.MoveNext();$c.get_Current()"
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(0x1f600)),
            Ok(Value::Int32(2)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(98)),
            Ok(Value::Boolean(true)),
            Ok(Value::Char(0xd83d)),
            Err("NullReferenceException"),
            Err("NullReferenceException")
        ]
    );
}

#[test]
fn dictionary_entries_are_copies_and_deconstruct_writes_both_cells() {
    assert_eq!(
        events(
            "$d=[ordered]@{x=42}; $e=$d.GetEnumerator();$e.get_Current();$e.MoveNext();$e.Current.set_Value(9);$e.Value;$k=0;$v=0;$e.Entry.Deconstruct([ref]$k,[ref]$v);$k;$v;$e.Entry.Deconstruct(1,2)"
        ),
        [
            Err("InvalidOperationException"),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(42)),
            Ok(Value::String("x".into())),
            Ok(Value::Int32(42)),
            Err("NonRefArgumentToRefParameterMsg")
        ]
    );
    assert_eq!(
        events("$ro=([ordered]@{x=1}).AsReadOnly();$ro.x=2;$ro['x']=3;$ro.x"),
        [
            Err("System.NotSupportedException"),
            Err("System.NotSupportedException"),
            Ok(Value::Int32(1))
        ]
    );
}

#[test]
fn typed_buffers_distinguish_direct_and_bound_span_calls() {
    assert_eq!(
        events(
            "$b=[byte[]]::new(4); $n=9; $r=[ref]$n; (12).TryWriteBigEndian($b,$r);$n;$b[3];(12).TryWriteLittleEndian.Invoke($b,$r);$b[0];$r.Value=17;$n; $n=27;$r.Value"
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(4)),
            Ok(Value::Byte(12)),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Byte(0)),
            Ok(Value::Int32(17)),
            Ok(Value::Int32(27))
        ]
    );
    assert_eq!(
        events(
            "$b=[byte[]]::new(2);$n=7;(12).TryWriteBigEndian($b,[ref]$n);$n;(12).TryFormat($b,[ref]$n,'X2');$n;$b;(12).TryFormat($b,1);(12).TryFormat($b,[ref]$missing)"
        ),
        [
            Ok(Value::Boolean(false)),
            Ok(Value::Int32(0)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(2)),
            Ok(Value::Byte(48)),
            Ok(Value::Byte(67)),
            Err("NonRefArgumentToRefParameterMsg"),
            Err("NonExistingVariableReference")
        ]
    );
    assert_eq!(
        events(
            "$c=[char[]]::new(2); 'yes'.TryCopyTo($c); 'xy'.CopyTo($c); $c; 'xyz'.CopyTo($c);'a'.TryCopyTo.Invoke($c);'a'.GetPinnableReference();(1,2).Address(0);(1,2).Address.Invoke(1)"
        ),
        [
            Ok(Value::Boolean(false)),
            Ok(Value::Char(120)),
            Ok(Value::Char(121)),
            Err("ArgumentException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("System.InvalidOperationException"),
            Err("System.InvalidOperationException"),
            Ok(Value::Int32(2))
        ]
    );
}

#[test]
fn serialization_writes_typed_fields_without_deserializing_code() {
    assert_eq!(
        events(
            "$ctx=[Runtime.Serialization.StreamingContext]::new(1);$f=[Runtime.Serialization.FormatterConverter]::new();$i=[Runtime.Serialization.SerializationInfo]::new([decimal],$f); $n=-1.10d; $n.GetObjectData($i,$ctx);$i.MemberCount;$i.GetInt32('lo');$i.GetInt32('flags');$n.GetObjectData($i,$ctx);$n.OnDeserialization($null)"
        ),
        [
            Ok(Value::Int32(4)),
            Ok(Value::Int32(110)),
            Ok(Value::Int32(-2147352576)),
            Err("SerializationException")
        ]
    );
    assert_eq!(
        events(
            "$d=@{a=42};$ctx=[Runtime.Serialization.StreamingContext]::new(1);$f=[Runtime.Serialization.FormatterConverter]::new();$i=[Runtime.Serialization.SerializationInfo]::new($d.GetType(),$f);$d.GetObjectData($i,$ctx);$i.MemberCount;$i.GetInt32('HashSize');$i.GetInt32('Version');$i.GetValue('Values',[object[]]);([ordered]@{}).OnDeserialization($null)"
        ),
        [
            Ok(Value::Int32(6)),
            Ok(Value::Int32(3)),
            Ok(Value::Int32(1)),
            Ok(Value::Int32(42)),
            Err("SerializationException")
        ]
    );
}

#[test]
fn list_entries_distinguish_temporary_boxes_and_copies() {
    assert_eq!(
        events(
            "$d=[ordered]@{A=2;B=4};$d.set_Item('a',66);$d.Keys.get_Item(0); $l=$d.Keys.SyncRoot; $l.Item(0).set_Value(88);$d[0];$d.A; $e=$l.Item(0);$e.set_Value(99); $d[0]; $e.Value; $s=$l[0].set_Value;$s.Invoke(111);$d[0]"
        ),
        [
            Ok(Value::String("a".into())),
            Ok(Value::Int32(88)),
            Ok(Value::Int32(66)),
            Ok(Value::Int32(88)),
            Ok(Value::Int32(99)),
            Ok(Value::Int32(88))
        ]
    );
    assert_eq!(
        events(
            "$d=[ordered]@{}; $l=$d.Keys.SyncRoot; $l.AddRange((1,2,3,4)); $r=$l.GetRange(1,2); $l.Clear(); $r.Count;$r.get_Count(); $r.Capacity;$r.get_Capacity(); $r.SyncRoot.Equals($l); $r.get_IsReadOnly()"
        ),
        [
            Ok(Value::Null),
            Err("InvalidOperationException"),
            Ok(Value::Int32(4)),
            Ok(Value::Int32(4)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false))
        ]
    );
}

#[test]
fn typed_references_and_cursor_sources_survive_collection() {
    let source = format!(
        "$a=1,2;$e=$a.GetEnumerator();$next=$e.MoveNext;$a=$null; $n=42;$r=[ref]$n; $n='changed';{} $r.GetType().Name; $r.Value; $next.Invoke();$e.Current; $e",
        "$junk=@{};".repeat(140)
    );
    assert_eq!(
        events(&source),
        [
            Ok(Value::String("PSReference`1".into())),
            Ok(Value::String("changed".into())),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(1)),
            Ok(Value::Int32(2))
        ]
    );
}

#[test]
fn unsupported_span_conversions_do_not_overwrite_destinations() {
    assert_eq!(
        events(
            "$dest=[byte[]]::new(8);$n=11; $true.TryFormat($dest,[ref]$n); (3).TryFormat($dest,[ref]$n,$null,$null);(3).TryFormat($dest,[ref]$n,'X','en-US');$dest[0];$n"
        ),
        [
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest"),
            Ok(Value::Byte(0)),
            Ok(Value::Int32(11))
        ]
    );
}

#[test]
fn remove_at_checks_backing_entries_before_mutation() {
    assert_eq!(
        events(
            "$d=[ordered]@{};$a=$d.Keys.SyncRoot;$a.Add(7);$a.Add($null);$d.RemoveAt(0);$d.RemoveAt(1);$d.Count"
        ),
        [
            Ok(Value::Int32(0)),
            Ok(Value::Int32(1)),
            Err("InvalidCastException"),
            Err("NullReferenceException"),
            Ok(Value::Int32(2))
        ]
    );
}

#[test]
fn bound_reference_returns_copy_one_utf16_code_unit() {
    assert_eq!(
        events(
            "'ab'.GetPinnableReference.Invoke();'😀'.GetPinnableReference.Invoke();''.GetPinnableReference.Invoke()"
        ),
        [
            Ok(Value::Char(97)),
            Ok(Value::Char(0xd83d)),
            Ok(Value::Char(0))
        ]
    );
}

#[test]
fn span_conversion_errors_respect_overload_and_call_path() {
    assert_eq!(
        events(
            r#"
        $m='a'.ToUpper.MemberType
        $c=[char[]]::new(16)
        $n=17
        $m.TryFormat($c,[ref]$n,$null,$null)
        $m.TryFormat($c,[ref]$n,'G',7)
        (3).TryFormat($c,[ref]$n,$null)
        (3).TryWriteLittleEndian.Invoke('abc',1)
        (3).TryWriteLittleEndian('abc',1)
        $n
        $m.TryFormat($c,[ref]$n,'D',$null)
        $n
        $c[0]
    "#
        ),
        [
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("NonRefArgumentToRefParameterMsg"),
            Ok(Value::Int32(17)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(2)),
            Ok(Value::Char(54))
        ]
    );
}

#[test]
fn serialization_get_value_converts_the_stored_field_to_the_requested_type() {
    assert_eq!(
        events(
            r#"
        $ctx=[Runtime.Serialization.StreamingContext]::new(1)
        $f=[Runtime.Serialization.FormatterConverter]::new()
        $i=[Runtime.Serialization.SerializationInfo]::new([decimal],$f)
        $n=-1.10d
        $n.GetObjectData($i,$ctx)
        $i.GetValue('lo',[string])
        $i.GetValue.Invoke('lo',[long])
        $i.GetValue('lo',$null)
        $i.GetValue('lo','abc')
        $i.GetValue('lo',[object[]])
        $i.GetValue($null,[int])
        $i.GetInt32('lo')
    "#
        ),
        [
            Ok(Value::String("110".into())),
            Ok(Value::Int64(110)),
            Err("ArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("InvalidCastException"),
            Err("SerializationException"),
            Ok(Value::Int32(110))
        ]
    );
}

#[test]
fn serialization_preserves_box_aliases_and_fields_added_before_a_collision() {
    assert_eq!(
        events(
            r#"
        $ctx=[Runtime.Serialization.StreamingContext]::new(1)
        $f=[Runtime.Serialization.FormatterConverter]::new()
        $i=[Runtime.Serialization.SerializationInfo]::new([int],$f)
        $o=[ordered]@{A=2}
        $d=@{A=2}
        $o.GetObjectData($i,$ctx)
        $d.GetObjectData($i,$ctx)
        $i.MemberCount
        $i.GetValue('ArrayList','array')[0].set_Value(88)
        $o[0]
        $i.GetValue('Version','datetime')
        $n=1.5d
        $n.GetObjectData($i,$ctx)
        $i.MemberCount
        $i.GetInt32('lo')
    "#
        ),
        [
            Err("SerializationException"),
            Ok(Value::Int32(6)),
            Ok(Value::Int32(88)),
            Err("InvalidCastException"),
            Ok(Value::Int32(10)),
            Ok(Value::Int32(15))
        ]
    );
}

#[test]
fn copied_dictionary_entries_use_field_equality_in_every_key_operation() {
    assert_eq!(
        events(
            r#"
        $e=@{x=1}.GetEnumerator()
        $e.MoveNext()
        $a=$e.Entry
        $b=$a
        $h=@{}
        $h[$a]=42
        $h[$b]
        $h.ContainsKey($b)
        $h.Add($b,99)
        $h[$b]=43
        $h.Count
        $h.get_Item($a)
        $h.Remove($b)
        $h.Count
        $o=[ordered]@{}
        $o.Insert(0,$a,17)
        $o.Insert(1,$b,18)
        $o.Keys.IndexOf($b)
        $o.set_Item($b,19)
        $o[$a]
        $o.Remove($a)
        $o.Count
    "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(42)),
            Ok(Value::Boolean(true)),
            Err("ArgumentException"),
            Ok(Value::Int32(1)),
            Ok(Value::Int32(43)),
            Ok(Value::Int32(0)),
            Err("ArgumentException"),
            Ok(Value::Int32(0)),
            Ok(Value::Int32(19)),
            Ok(Value::Int32(0))
        ]
    );
}

#[test]
fn comparer_types_distinguish_ordinal_modes_and_share_culture_implementation() {
    let text = |s: &str| Ok(Value::String(s.into()));
    assert_eq!(
        events(
            r#"
        [StringComparer]::Ordinal.GetType().FullName
        [StringComparer]::OrdinalIgnoreCase.GetType().FullName
        [StringComparer]::InvariantCulture.GetType().FullName
        [StringComparer]::CurrentCultureIgnoreCase.GetType().FullName
    "#
        ),
        [
            text("System.OrdinalCaseSensitiveComparer"),
            text("System.OrdinalIgnoreCaseComparer"),
            text("System.CultureAwareComparer"),
            text("System.CultureAwareComparer")
        ]
    );
}

#[test]
fn numeric_formats_preserve_utf16_literals_escapes_and_destination_units() {
    let high = Ok(Value::Char(0xd800));
    assert_eq!(
        events(
            r#"
        $f=([char]0xd800).ToString()
        (1).ToString($f)[0]
        (12).ToString('0\')
        (12).ToString('0\#')
        $c=[char[]]::new(4)
        $n=9
        (12).TryFormat($c,[ref]$n,[char[]]@(0xd800))
        $n
        $c[0]
        (12).TryFormat($c,[ref]$n,[char[]]@(48,0xd800))
        $n
        $c[2]
        $bytes=[byte[]]::new(4)
        (12).TryFormat($bytes,[ref]$n,$f)
    "#
        ),
        [
            high.clone(),
            Ok(Value::String("12".into())),
            Ok(Value::String("12#".into())),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(1)),
            high.clone(),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(3)),
            high,
            Err("ArgumentOutOfRangeException")
        ]
    );
}

#[test]
fn converter_identity_entry_hash_and_utf8_format_errors_follow_the_adapter() {
    let out = events(
        r#"
        $a=[Runtime.Serialization.FormatterConverter]::new()
        $b=[Runtime.Serialization.FormatterConverter]::new()
        $d=@{}
        $d[$a]=3
        $d.ContainsKey($b)
        $a.Equals($b)
        $a.Equals($a)
        $e=@{x=1}.GetEnumerator()
        $e.MoveNext()
        $first=$e.Entry
        $second=$first
        $second.set_Value(9)
        $first.GetHashCode()
        $second.GetHashCode()
        $n=11
        $buf=[byte[]]::new(12)
        (123).TryFormat($buf,[ref]$n,'0😀')
        $n
        $buf[0]
    "#,
    );
    assert_eq!(
        &out[..4],
        &[
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true))
        ]
    );
    assert!(matches!(out[4], Ok(Value::Int32(_))));
    assert_eq!(out[4], out[5]);
    assert_eq!(
        &out[6..],
        &[
            Err("ArgumentOutOfRangeException"),
            Ok(Value::Int32(11)),
            Ok(Value::Byte(0))
        ]
    );
}
