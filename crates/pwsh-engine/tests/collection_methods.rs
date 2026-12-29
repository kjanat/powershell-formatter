//! Native collection methods, checked against PowerShell 7.7.1.
use pwsh_engine::run_with_streams;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::ViewKind;
use std::ops::ControlFlow::Continue;

fn text(s: &str) -> Value {
    Value::String(s.into())
}

fn events(source: &str) -> (Vec<Value>, Vec<String>) {
    let mut session = Session::default();
    let mut output = vec![];
    let mut errors = vec![];
    let result = run_with_streams(&mut session, source, |r| {
        match r {
            Ok(item) => output.push(item.value().clone()),
            Err(e) => errors.push(e.stream_record().unwrap().0.to_owned()),
        }
        Continue(())
    });
    assert_eq!(result.unwrap(), Continue(()));
    assert_eq!(session.live_objects(), 0);
    (output, errors)
}

fn values(source: &str) -> Vec<Value> {
    let (out, errors) = events(source);
    assert!(errors.is_empty(), "{errors:?}");
    out
}

#[test]
fn arrays_clear_in_place_and_copy_with_clr_widening() {
    assert_eq!(
        values(
            r#"
        $a=[int[]](1,2)
        $dst=[long[]](3,4,5)
        $a.CopyTo($dst,1)
        $a.Initialize()
        $a.Address.Invoke(1)
        $a.Clear()
        $a
        $dst
        $letters='a','b'
        $letters.CompareTo(('A','b'),[StringComparer]::OrdinalIgnoreCase)
        $letters.CompareTo(('x','b'),[StringComparer]::Ordinal)
    "#
        ),
        [
            Value::Int32(2),
            Value::Int32(0),
            Value::Int32(0),
            Value::Int64(3),
            Value::Int64(1),
            Value::Int64(2),
            Value::Int32(0),
            Value::Int32(-23)
        ]
    );
}

#[test]
fn arrays_distinguish_fixed_size_mutations_from_invalid_copy_destinations() {
    let (out, errors) = events(
        r#"
        $a=1,2
        $a.Add(3)
        $a.Insert(0,3)
        $a.Remove(2)
        $a.RemoveAt(0)
        $a.CopyTo($null,0)
        $a.CopyTo($a,-1)
        $a.CopyTo($a,1)
        $a.CopyTo([string[]]('x','y'),0)
        $a.CompareTo($a,$null)
        $a.Equals($a,$null)
        $a.GetHashCode($null)
        $a
    "#,
    );
    assert_eq!(
        errors,
        [
            "NotSupportedException",
            "NotSupportedException",
            "NotSupportedException",
            "NotSupportedException",
            "ArgumentNullException",
            "ArgumentOutOfRangeException",
            "ArgumentException",
            "InvalidCastException",
            "NullReferenceException",
            "MethodCountCouldNotFindBest",
            "MethodCountCouldNotFindBest"
        ]
    );
    assert_eq!(out, [Value::Int32(1), Value::Int32(2)]);
}

#[test]
fn ordered_read_only_aliases_and_views_stay_live() {
    let (out, errors) = events(
        r#"
        $d=[ordered]@{A=1;B=2}
        $r=$d.AsReadOnly()
        $k=$r.Keys
        $v=$r.Values
        $d.Insert(1,'C',3)
        $r.get_IsReadOnly()
        $r.get_IsFixedSize()
        $k.Contains('c')
        $k.IndexOf('b')
        $k.Item(1)
        $v.get_Item(1)
        $v.Contains('3')
        $r.Add('bad',0)
        $r.RemoveAt(0)
        $r.set_Item(0,99)
        $k.Clear()
        $v.set_Item(0,99)
        $d.Insert(0,'a',5)
        $d.RemoveAt(-1)
        $d.RemoveAt(2)
        $r.Count
        $k.Count
        $r.A
    "#,
    );
    assert_eq!(
        out,
        [
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Int32(2),
            text("C"),
            Value::Int32(3),
            Value::Boolean(false),
            Value::Int32(2),
            Value::Int32(2),
            Value::Int32(1)
        ]
    );
    assert_eq!(
        errors,
        [
            "NotSupportedException",
            "NotSupportedException",
            "NotSupportedException",
            "NotSupportedException",
            "NotSupportedException",
            "ArgumentException",
            "ArgumentOutOfRangeException"
        ]
    );
}

#[test]
fn dictionary_copies_box_independent_entries_and_typed_keys() {
    assert_eq!(
        values(
            r#"
        $d=[ordered]@{A=1}
        $o=0,0
        $d.CopyTo($o,0)
        $e=$o[0]
        $e.ToString()
        $e.set_Key('Z')
        $e.set_Value(9)
        $e.ToString()
        $d.A
        $d.Add('B',2)
        $names=[string[]]('x','y')
        $d.Keys.CopyTo($names,0)
        $names
        $plain=@{P=42}
        $plain.Values.CopyTo($o,1)
        $o[1]
        $plain.CopyTo($o,1)
        $o[1].Key
    "#
        ),
        [
            text("[A, 1]"),
            text("[Z, 9]"),
            Value::Int32(1),
            text("A"),
            text("B"),
            Value::Int32(42),
            text("P")
        ]
    );
}

#[test]
fn ordered_copy_uses_the_lookup_table_while_views_enumerate_the_list() {
    let (out, errors) = events(
        r#"
        $d=[ordered]@{A=1}
        $d.set_Item('a',2)
        $o=[object[]]::new(1)
        $d.CopyTo($o,0)
        $o[0].ToString()
        $d.Keys.CopyTo($o,0)
        $o[0]
        $d.Keys.SyncRoot.Item(0).set_Value(99)
        $d.Values.CopyTo($o,0)
        $o[0]
        $d.AsReadOnly().CopyTo.Invoke($o,0)
        $o[0].ToString()
        $d.Keys.SyncRoot.Clear()
        $d.Count
        $o[0]=0
        $d.CopyTo($o,0)
        $o[0].ToString()
        $d.CopyTo([object[]]::new(0),0)
    "#,
    );
    assert_eq!(
        out,
        [
            text("[A, 2]"),
            text("a"),
            Value::Int32(99),
            text("[A, 2]"),
            Value::Int32(0),
            text("[A, 2]")
        ]
    );
    assert_eq!(errors, ["ArgumentException"]);
}

#[test]
fn string_collection_binds_to_string_and_copies_into_typed_arrays() {
    assert_eq!(
        values(
            r#"
        $s='a'.Substring.OverloadDefinitions
        $s.Add(21)
        $s.Insert(0,123)
        $s.set_Item(0,456)
        $s.get_Item(0)
        $s.IndexOf(21)
        $s.Contains(456)
        $s.Remove(21)
        $s.Remove(21)
        $s.RemoveAt(0)
        $s.Clear()
        $s.Add(7)
        $s.Add($null)
        $out=[string[]]('x','y')
        $s.CopyTo($out,0)
        $out
    "#
        ),
        [
            text("456"),
            Value::Int32(3),
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Boolean(false),
            text("7"),
            text("")
        ]
    );
}

#[test]
fn array_list_uses_live_ranges_and_separate_dictionary_key_lookup() {
    let (out, errors) = events(
        r#"
        $d=[ordered]@{A=1;B=2}
        $a=$d.Keys.SyncRoot
        $a.Capacity
        $a.IndexOf($a[1])
        $a.Contains($a[0])
        $a.Sort()
        $a.Reverse()
        $d.Keys.get_Item(0)
        $a.RemoveAt(0)
        $d.Count
        $d.B
        $a.TrimToSize()
        $a.get_Capacity()
        $a.set_Capacity(8)
        $a.Capacity
        $b=$a.Clone()
        $b.Clear()
        $b.Add(11)
        $b.Insert(0,5)
        $r=$b.GetRange(0,1)
        $r.set_Item(0,7)
        $b.Item(0)
        $r.Add(8)
        $b.Count
        $b.Remove(11)
        $r.Item(0)
        $r.get_Item(0)
        $a.Count
    "#,
    );
    assert_eq!(
        out,
        [
            Value::Int32(2),
            Value::Int32(1),
            Value::Boolean(true),
            text("B"),
            Value::Int32(1),
            Value::Int32(2),
            Value::Int32(1),
            Value::Int32(8),
            Value::Int32(0),
            Value::Int32(7),
            Value::Int32(1),
            Value::Int32(3),
            Value::Int32(1)
        ]
    );
    assert_eq!(
        errors,
        [
            "InvalidOperationException",
            "ExceptionWhenGetting",
            "InvalidOperationException"
        ]
    );
}

#[test]
fn array_list_bulk_methods_preserve_search_and_copy_offsets() {
    assert_eq!(
        values(
            r#"
        $d=[ordered]@{}
        $l=$d.Keys.SyncRoot
        $l.AddRange((1,2))
        $l.InsertRange(1,(5,6))
        $l.SetRange(1,(9,8))
        $l.RemoveRange(1,1)
        $l.Reverse(0,3)
        $l.Sort(0,3,$null)
        $l.IndexOf(8,1,2)
        $l.LastIndexOf(2,1,2)
        $l.BinarySearch(0,3,6,$null)
        $l.BinarySearch(8)
        $l.ToArray([int]).GetType().Name
        $l.ToArray()
        $out=0,0,0
        $l.CopyTo(1,$out,0,2)
        $out
    "#
        ),
        [
            Value::Int32(2),
            Value::Int32(1),
            Value::Int32(-3),
            Value::Int32(2),
            text("Int32[]"),
            Value::Int32(1),
            Value::Int32(2),
            Value::Int32(8),
            Value::Int32(2),
            Value::Int32(8),
            Value::Int32(0)
        ]
    );
}

#[test]
fn detached_lookup_and_ranges_trace_all_children_and_release_cycles() {
    let mut session = Session::default();
    let (root, alias, child) = {
        let mut f = session.frame();
        let d = f.dictionary(Order::Ordered);
        let child = f.array(vec![Value::Object(d)]).unwrap();
        f.set(d, "child", Value::Object(child)).unwrap();
        let alias = f.read_only(d).unwrap();
        let list = f.view(alias, ViewKind::Entries).unwrap();
        f.splice_list(list, 0, 1, vec![Value::Object(alias)])
            .unwrap();
        let range = f.list_range(list, 0, 1).unwrap();
        (f.retain(Value::Object(range)).unwrap(), alias, child)
    };
    session.collect();
    let Object::Dictionary(d) = session.inspect(alias).unwrap() else {
        panic!()
    };
    assert_eq!(d.get("child"), Some(&Value::Object(child)));
    assert!(session.inspect(child).is_ok());
    drop(root);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn ordered_writes_use_the_supplied_spelling_only_for_named_access() {
    assert_eq!(
        values(
            r#"
            $d=[ordered]@{A=0;B=1}
            $r=$d.AsReadOnly()
            $k=$r.Keys
            $d.set_Item('a',2)
            $k.get_Item(0)
            $d[0]=3
            $k.get_Item(0)
            $d['A']=4
            $k.get_Item(0)
            $d.a=5
            $k.get_Item(0)
            $d.set_Item(0,6)
            $k.get_Item(0)
            $d.Item.InvokeSet(7,'A')
            $k.get_Item(0)
            $r.a
            $r.Count
            $u=@{A=1}
            $u.set_Item('a',2)
            $u.a=3
            $u['a']=4
            $u.Keys
            $u.A
        "#
        ),
        [
            text("a"),
            text("a"),
            text("A"),
            text("a"),
            text("a"),
            text("A"),
            Value::Int32(7),
            Value::Int32(2),
            text("A"),
            Value::Int32(4)
        ]
    );
}

#[test]
fn direct_entry_access_mutates_the_box_but_assignment_copies_it() {
    assert_eq!(
        values(
            r#"
            $d=[ordered]@{A=1;B=2}
            $a=$d.Keys.SyncRoot
            $e=$a.GetEnumerator()
            $e.MoveNext()
            $v=$a.Item(0)
            $v.set_Value(9)
            $v.Value
            $d[0]
            $e.Current.set_Value(44)
            $d[0]
            $d.A
            $a[0].set_Value(88)
            $e.Current.Value
            $d[0]
            $v.Value
            $a.Item(0).set_Key('Z')
            $d.Keys.get_Item(0)
            $d.A
            $d.set_Item(0,93)
            $e.Current.set_Value(72)
            $d[0]
            $e.Current.Value
            $d.Z
        "#
        ),
        [
            Value::Boolean(true),
            Value::Int32(9),
            Value::Int32(1),
            Value::Int32(44),
            Value::Int32(1),
            Value::Int32(88),
            Value::Int32(88),
            Value::Int32(9),
            text("Z"),
            Value::Int32(1),
            Value::Int32(93),
            Value::Int32(72),
            Value::Int32(93)
        ]
    );
}

#[test]
fn boxed_entries_are_copied_for_variables_but_retained_in_object_slots() {
    let result = values(
        r#"
        $a=([ordered]@{x=1}).Keys.SyncRoot.Item(0)
        $h=@{}
        $h.x=$b=$a
        $h['y']=$a
        $arr=0,0
        $arr[0]=$a
        $c=$a
        $c.Value=$a
        $r=[ref]$b
        $r.Value=$a
        $other=0
        $alias=[ref]$other
        $alias.set_Value($a)
        $s=[ref]0
        $s.Value=$a
        function New-Binding { $n=0; [ref]$n }
        $escaped=New-Binding
        $escaped.Value=$a
        $a.set_Value(9)
        $h.x.Value
        $h.y.Value
        $arr[0].Value
        $c.Value.Value
        $b.Value
        $other.Value
        $s.Value.Value
        $escaped.Value.Value
    "#,
    );
    assert_eq!(result, [9, 9, 9, 9, 1, 1, 9, 9].map(Value::Int32));
}

#[test]
fn foreach_retains_input_boxes_but_emitted_scalars_are_copied() {
    let result = values(
        r#"
        $d=[ordered]@{x=1}
        $l=$d.Keys.SyncRoot
        $l.Item(0) | % { $_.set_Value(7); $PSItem.Value }
        1 | % { $l.Item(0) } | % { $_.set_Value(8) }
        $d[0]
        1 | % { $l } | % { $_.set_Value(9) }
        $d[0]
        $h=@{}
        $h.a=1 | % { $l.Item(0) }
        $l | % { process { $_.set_Value(10) } }
        $h.a.Value
        $d[0]
    "#,
    );
    assert_eq!(result, [7, 7, 9, 9, 10].map(Value::Int32));
}

#[test]
fn array_list_shallow_copies_and_reorders_retain_the_boxed_entry() {
    assert_eq!(
        values(
            r#"
            $d=[ordered]@{A=1;B=2}
            $a=$d.Keys.SyncRoot
            $e=$a.GetEnumerator()
            $e.MoveNext()
            $c=$a.Clone()
            $c.Item(0).set_Value(20)
            $d[0]
            $e.Current.Value
            $a.Reverse()
            $e.Current.set_Value(22)
            $d[1]
            $a.ToArray()[1].set_Value(44)
            $c.Item(0).Value
            $out=0,0
            $a.CopyTo($out,0)
            $out[1].set_Value(88)
            $d[1]
            $d.A
            $a.RemoveAt(1)
            $c.Item(0).set_Value(99)
            $out[1].Value
            $d.Count
        "#
        ),
        [
            Value::Boolean(true),
            Value::Int32(20),
            Value::Int32(20),
            Value::Int32(22),
            Value::Int32(44),
            Value::Int32(88),
            Value::Int32(1),
            Value::Int32(99),
            Value::Int32(1)
        ]
    );
}

#[test]
fn cloning_a_nested_range_keeps_the_root_and_absolute_offset() {
    assert_eq!(
        values(
            r#"
            $d=[ordered]@{A=1;B=2;C=3}
            $a=$d.Keys.SyncRoot
            $a.set_Capacity(12)
            $r=$a.GetRange(1,2).GetRange(1,1)
            $c=$r.Clone()
            $c.Capacity
            $c.SyncRoot.Count
            $c.SyncRoot.get_Item(0).Key
            $c.Item(0).Key
            $c.Item(0).set_Value(33)
            $d[2]
            $c.Add(7)
            $c.SyncRoot.Count
            $c.Count
            $a.Count
            $r.Count
        "#
        ),
        [
            Value::Int32(3),
            Value::Int32(3),
            text("A"),
            text("C"),
            Value::Int32(33),
            Value::Int32(1),
            Value::Int32(4),
            Value::Int32(2),
            Value::Int32(3),
            Value::Int32(1)
        ]
    );
}

#[test]
fn stale_ranges_retain_capacity_and_validate_enumerator_arguments_before_version() {
    let (out, errors) = events(
        r#"
        $d=[ordered]@{A=1;B=2}
        $a=$d.Keys.SyncRoot
        $r=$a.GetRange(0,1)
        $e=$r.GetEnumerator()
        $e.MoveNext()
        $a.Clear()
        $r.get_Capacity()
        $r.SyncRoot.Count
        $r.GetEnumerator()
        $r.GetEnumerator(0,0)
        $r.GetEnumerator('x',1)
        $r.GetEnumerator(-1,1)
        $r.GetEnumerator(0,2)
        $r.GetRange(1,1)
        $r.GetRange(0,1)
        $r.TrimToSize()
        $r.Clone()
        $copy=$e.Clone()
        $copy.Current.Key
        $copy.MoveNext()
        $e.Reset()
        $s='a'.Substring.OverloadDefinitions
        $sc=$s.GetEnumerator()
        $s.Clear()
        $sc.Dispose()
        42
    "#,
    );
    assert_eq!(
        out,
        [
            Value::Boolean(true),
            Value::Int32(2),
            Value::Int32(0),
            text("A"),
            Value::Int32(42)
        ]
    );
    assert_eq!(
        errors,
        [
            "InvalidOperationException",
            "InvalidOperationException",
            "MethodArgumentConversionInvalidCastArgument",
            "ArgumentOutOfRangeException",
            "ArgumentException",
            "ArgumentException",
            "InvalidOperationException",
            "NotSupportedException",
            "InvalidOperationException",
            "InvalidOperationException",
            "InvalidOperationException"
        ]
    );
}

#[test]
fn ordered_cursors_observe_box_mutation_and_cast_only_on_access() {
    let (out, errors) = events(
        r#"
        $d=[ordered]@{A=1}
        $a=$d.Keys.SyncRoot
        $e=$d.GetEnumerator()
        $k=$d.Keys.GetEnumerator()
        $e.MoveNext()
        $k.MoveNext()
        $a.Item(0).set_Value(88)
        $a.Item(0).set_Key('Z')
        $k.Current
        $e.Current.set_Value(44)
        $e.Value
        $d.set_Item(0,77)
        $e.Value
        $d[0]
        $a.Clear()
        $a.Add(9)
        $a.Add($null)
        $b=$d.GetEnumerator()
        $b.MoveNext()
        $b.get_Current()
        $b.MoveNext()
        $b.get_Key()
    "#,
    );
    assert_eq!(
        out,
        [
            Value::Boolean(true),
            Value::Boolean(true),
            text("Z"),
            Value::Int32(88),
            Value::Int32(88),
            Value::Int32(77),
            Value::Int32(0),
            Value::Int32(1),
            Value::Boolean(true),
            Value::Boolean(true)
        ]
    );
    assert_eq!(errors, ["InvalidCastException", "NullReferenceException"]);
}

#[test]
fn enumeration_failure_cancels_only_the_assignment_running_the_failed_pipeline() {
    let (out, errors) = events(
        r#"
        $h=@{a=3}
        $x=77
        $x=$h.Values | % { $h.a=5; $_ }
        $x
        $x=$h.Values | % { $_ }
        $x
        function Emit { $h.Values | % { $h.a=7; $_ }; 22 }
        $x=Emit
        $x
    "#,
    );
    assert_eq!(out, [77, 5, 5, 22].map(Value::Int32));
    assert_eq!(errors, ["BadEnumeration", "BadEnumeration"]);
}

#[test]
fn pipeline_enumeration_checks_live_versions_and_preserves_error_context() {
    assert_eq!(
        events(
            r#"
            $a=([ordered]@{A=1;B=2}).Keys.SyncRoot
            $r=$a.GetRange(1,1)
            $e=$a.GetEnumerator()
            $a | ForEach-Object { $_.Key; $a.Clear() }
            $r
            @($r)
            [object[]]$r
            $e
            42
        "#
        ),
        (
            vec![text("A"), Value::Int32(42)],
            vec![
                "BadEnumeration".into(),
                "ExceptionInGetEnumerator".into(),
                "ExceptionInGetEnumerator".into(),
                "InvalidCastExceptionEnumerableToArray".into(),
                "BadEnumeration".into()
            ]
        )
    );
    assert_eq!(
        values("$e=(1,2).GetEnumerator();([object[]]$e).Count;@($e).Count;$e.MoveNext()"),
        [Value::Int32(1), Value::Int32(2), Value::Boolean(false)]
    );
}

#[test]
fn array_expressions_consume_each_statement_before_the_next_mutation() {
    assert_eq!(
        events(
            r#"
            $e=(1,2).GetEnumerator()
            @($e;$e.MoveNext())
            $a=([ordered]@{A=1;B=2}).Keys.SyncRoot
            $r=$a.GetRange(1,1)
            @($r;$a.Clear()).Count
            [string]$r
            $r[0,1].Count
            $r[0,1]
            42
        "#
        ),
        (
            vec![
                Value::Int32(1),
                Value::Int32(2),
                Value::Boolean(false),
                Value::Int32(1),
                Value::Int32(2),
                Value::Null,
                Value::Null,
                Value::Int32(42)
            ],
            vec!["InvalidCastFromAnyTypeToString".into()]
        )
    );
}

#[test]
fn substring_keys_match_case_without_replacing_unpaired_surrogates() {
    assert_eq!(
        values(
            r#"
        $h=@{}
        $h['A😀'.Substring(0,2)]=42
        $h['a😀'.Substring(0,2)]
        $h['a😀'.Substring(0,2)]=17
        $h.Count
        $h.ContainsKey('a�')
        $d=[ordered]@{}
        $a='A😀'.Substring(0,2)
        $b='a😀'.Substring(0,2)
        $d[$a]=42
        $d.Keys.Contains($b)
        $d.Keys.IndexOf.Invoke($b)
        $d[$b]=1
        $d.Count
        $d.Remove($a)
        $d.Count
    "#
        ),
        [
            Value::Int32(42),
            Value::Int32(1),
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Int32(0),
            Value::Int32(1),
            Value::Int32(0)
        ]
    );
}

#[test]
fn computed_keys_preserve_utf16_in_storage_and_render_only_for_diagnostics() {
    let mut session = Session::default();
    let mut output = vec![];
    let mut errors = vec![];
    let result = run_with_streams(
        &mut session,
        r#"
        $a='A😀'.Substring(0,2)
        $b='a😀'.Substring(0,2)
        $h=@{}
        $h.$a=41
        $h.$b
        $h.Add($b,55)
        $d=[ordered]@{}
        $d.$a=42
        $d.$b
        $d.Insert(0,$b,99)
        $side=@{}
        @{$a=1;$b=$side.Add(1,2);z=$side.Add(3,4)}
        $side.Count
        $empty=$null
        @{$empty=1}
        7
    "#,
        |event| {
            match event {
                Ok(item) => output.push(item.value().clone()),
                Err(e) => errors.push(e.stream_record().unwrap()),
            }
            Continue(())
        },
    );
    assert_eq!(result.unwrap(), Continue(()));
    assert_eq!(
        output,
        [
            Value::Int32(41),
            Value::Int32(42),
            Value::Int32(1),
            Value::Int32(7)
        ]
    );
    assert_eq!(errors.len(), 4);
    for (id, message) in &errors[..2] {
        assert_eq!(*id, "ArgumentException");
        assert!(
            message.contains("Key in dictionary: 'A�'  Key being added: 'a�'"),
            "{message}"
        );
    }
    assert_eq!(
        errors[2],
        (
            "DuplicateKeyInHashLiteral",
            "Duplicate keys 'a�' are not allowed in hash literals.".into()
        )
    );
    assert_eq!(errors[3].0, "InvalidNullKey");
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn boolean_cast_observes_live_ilist_contents_without_recursing_into_cycles() {
    assert_eq!(
        events(
            r#"
        $d=[ordered]@{}
        $a=$d.Keys.SyncRoot
        [bool]$a
        [bool]$d.Values
        [bool]@{}.Values
        $d.Add('k',0)
        [bool]$a
        [bool]$d.Values
        [bool]$d.Keys
        $a.Clear()
        $null=$a.Add(0)
        [bool]$a
        $r=$a.GetRange(0,1)
        [bool]$r
        $null=$a.Add(0)
        [bool]$a
        [bool]$r
        $a.Clear()
        $null=$a.Add($a)
        [bool]$a
        $a.Clear()
        $null=$a.Add([object[]]::new(0))
        [bool]$a
        [bool]([int[,]]::new(1,1))
        42
    "#
        ),
        (
            vec![
                false, false, true, true, false, true, false, false, true, true, false
            ]
            .into_iter()
            .map(Value::Boolean)
            .chain([Value::Int32(42)])
            .collect(),
            vec![
                "System.InvalidOperationException".into(),
                "System.ArgumentException".into()
            ]
        )
    );
}

#[test]
fn function_reference_writes_preserve_boxes_while_the_slot_is_live() {
    assert_eq!(
        values(
            r#"
        function Test-Local($x) {
            $y=0
            $a=([ordered]@{x=1}).Keys.SyncRoot.Item(0)
            $r=[ref]$x
            $s=[ref]$y
            $r.Value=$a
            $s.set_Value($a)
            $a.set_Value(9)
            $x.Value
            $y.Value
        }
        Test-Local 0
    "#
        ),
        [Value::Int32(9), Value::Int32(9)]
    );
}
