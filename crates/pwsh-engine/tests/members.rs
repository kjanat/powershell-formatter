use pwsh_engine::run;
use pwsh_engine::run_with_streams;
use pwsh_runtime::Object;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn values(source: &str) -> Vec<Value> {
    let mut session = Session::default();
    let mut values = Vec::new();
    assert_eq!(
        run(&mut session, source, |r| {
            values.push(r.value().clone());
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(session.live_objects(), 0);
    values
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

#[test]
fn returned_method_roots_its_receiver_and_cycle_across_safepoints() {
    let mut session = Session::default();
    let mut output = Vec::new();
    let script = format!(
        r#"
        function Make {{
            $d=@{{}}
            $bound=$d.aDd
            $d.cycle=$bound
            $d=$null
            {}
            $bound.Invoke('answer',42)
            return $bound
        }}
        Make
    "#,
        "$garbage=@{};".repeat(150)
    );
    assert_eq!(
        run(&mut session, &script, |r| {
            output.push(r);
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    let [root] = output.as_slice() else { panic!() };
    let Value::Object(h) = *root.value() else {
        panic!()
    };
    let Object::Member(m) = session.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(m.operation, pwsh_runtime::Operation::Add);
    let Value::Object(receiver) = m.receiver else {
        panic!()
    };
    let Object::Dictionary(d) = session.inspect(receiver).unwrap() else {
        panic!()
    };
    assert_eq!(d.get("cycle"), Some(root.value()));
    assert_eq!(d.get("answer"), Some(&Value::Int32(42)));
    assert_eq!(session.live_objects(), 2);
    drop(output);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn direct_calls_bypass_key_shadowing_while_bound_calls_keep_the_receiver() {
    assert_eq!(
        values(
            r#"
        $d=@{}
        $add=$d.Add
        $item=$d.Item
        $d.Add=$null
        $d.Item='stored'
        $d.Count=7
        $d.Add('x',1)
        $add.Invoke('y',2)
        $d.Add
        $d.Item
        $d.Count
        $d.get_Count()
        $d.Item('Y')
        $item.InvokeSet(9,'X')
        $d=$null
        $item.Invoke('x')
        $item.Invoke('missing')
    "#
        ),
        [
            Value::Null,
            text("stored"),
            Value::Int32(7),
            Value::Int32(5),
            Value::Int32(2),
            Value::Int32(9),
            Value::Null
        ]
    );
}

#[test]
fn metadata_names_overloads_and_identity() {
    assert_eq!(
        values(
            r#"
        $m='aB'.tOuPpEr
        $m.Name
        $m.MemberType
        $m.TypeNameOfValue
        $m.IsInstance
        $m.OverloadDefinitions.Count
        $m.OverloadDefinitions[0]
        $m.Value.Equals($m)
        $m.Copy().Equals($m)
        $m.Copy().Invoke()
        $m.GetType().Name
        $s='abc'.Chars
        $s.IsGettable
        $s.IsSettable
        $s.MemberType.ToString()
        $s.ToString()
    "#
        ),
        [
            text("ToUpper"),
            Value::from(pwsh_runtime::enums::PSMemberTypes::METHOD),
            text("System.Management.Automation.PSMethod"),
            Value::Boolean(true),
            Value::Int32(2),
            text("string ToUpper()"),
            Value::Boolean(true),
            Value::Boolean(false),
            text("AB"),
            text("PSMethod`1"),
            Value::Boolean(true),
            Value::Boolean(false),
            text("ParameterizedProperty"),
            text("char Chars(int index) {get;}")
        ]
    );
}

#[test]
fn scalar_dispatch_uses_the_captured_value_and_utf16_indices() {
    assert_eq!(
        values(
            r#"
        function Apply($member) { $member.Invoke(1,2) }
        $x='a😀z'
        $f=$x.Substring
        $c=$x.Chars
        $x='changed'
        Apply $f
        $f.Invoke.Invoke(3)
        $c.Invoke(1)
        $c.Invoke(2)
        $c.Invoke(3).ToString()
        $true.ToString.Invoke()
        $false.Equals.Invoke($true)
        $n=42
        $n.GetByteCount.Invoke()
        $n.ToString.Invoke('X4')
        $n.CompareTo(100)
    "#
        ),
        [
            text("😀"),
            text("z"),
            Value::Char(0xd83d),
            Value::Char(0xde00),
            text("z"),
            text("True"),
            Value::Boolean(false),
            Value::Int32(4),
            text("002A"),
            Value::Int32(-1)
        ]
    );
}

#[test]
fn views_follow_dictionary_mutation_and_suppress_void_results() {
    assert_eq!(
        values(
            r#"
        $d=@{}
        $keys=$d.Keys
        $values=$d.Values
        $add=$d.Add
        $remove=$d.Remove
        $d.Add('abc',42)
        $keys.Length
        $values
        $remove.Invoke('ABC')
        $keys.Count
        $add.Invoke('k',3)
        $values
        $d.Clear()
        $values.Count
    "#
        ),
        [3, 42, 0, 3, 0].map(Value::Int32)
    );
}

#[test]
fn binding_failures_resume_without_changing_the_receiver() {
    let mut session = Session::default();
    let mut events = Vec::new();
    let script = r#"$d=@{}; $d.Add('a',1); $d.Add.Invoke('A',2); $d.a; $null.Missing(); 'x'.Missing(); 'x'.Substring.Invoke(); 73"#;
    assert_eq!(
        run_with_streams(&mut session, script, |event| {
            events.push(
                event
                    .map(|r| r.value().clone())
                    .map_err(|e| e.stream_record().unwrap().0.to_owned()),
            );
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    assert_eq!(
        events,
        [
            Err("DotNetMethodException".into()),
            Ok(Value::Int32(1)),
            Err("InvokeMethodOnNull".into()),
            Err("MethodNotFound".into()),
            Err("MethodCountCouldNotFindBest".into()),
            Ok(Value::Int32(73))
        ]
    );
}

#[test]
fn numeric_and_typed_array_methods_keep_the_exact_receiver_type() {
    assert_eq!(
        values(
            r#"
            $long=1L
            $long.ToString.Invoke()
            $long.GetByteCount.Invoke()
            $byte=[byte]1
            $byte.CompareTo.Invoke([byte]2)
            $byte.GetByteCount.OverloadDefinitions[0]
            $single=[single]1
            $single.CompareTo.Invoke([single]1)
            $decimal=[decimal]4
            $decimal.CompareTo.Invoke([decimal]2)
            $array=[int[]](1,2)
            $array.Get.ToString()
            $array.Set.OverloadDefinitions[0]
            $array.Get.Invoke(1)
            $rect=[int[,]]::new(1,2)
            $rect.Get.ToString()
        "#
        ),
        [
            text("1"),
            Value::Int32(8),
            Value::Int32(-1),
            text("int IBinaryInteger[byte].GetByteCount()"),
            Value::Int32(0),
            Value::Int32(1),
            text("int Get(int )"),
            text("void Set(int , int )"),
            Value::Int32(2),
            text("int Get(int , int )")
        ]
    );
}

#[test]
fn host_can_call_a_returned_member_after_collection() {
    let mut session = Session::default();
    let mut methods = Vec::new();
    assert_eq!(
        run(
            &mut session,
            "$d=@{}; $d.Add; $d.Item; $d=$null",
            |method| {
                methods.push(method);
                Continue(())
            }
        )
        .unwrap(),
        Continue(())
    );
    session.collect();
    let mut other = Session::default();
    assert!(pwsh_engine::invoke_bound(&mut other, &methods[0], &[]).is_err());
    let other_handle = other.frame().dictionary(pwsh_runtime::Order::Ordered);
    assert!(
        pwsh_engine::invoke_bound(
            &mut session,
            &methods[0],
            &[text("test"), Value::Object(other_handle)]
        )
        .is_err()
    );
    assert!(
        pwsh_engine::invoke_bound(&mut session, &methods[0], &[text("test"), Value::Int32(42)])
            .unwrap()
            .is_none()
    );
    session.collect();
    for (key, expected) in [("TEST", Value::Int32(42)), ("absent", Value::Null)] {
        let returned = pwsh_engine::invoke_bound(&mut session, &methods[1], &[text(key)])
            .unwrap()
            .unwrap();
        assert_eq!(returned.value(), &expected);
    }
    drop(methods);
    session.collect();
    assert_eq!(session.live_objects(), 0);
}

#[test]
fn metadata_is_typed_and_overloads_are_independent_mutable_collections() {
    assert_eq!(
        values(
            r#"
        $m='abc'.Substring
        $m.GetType().FullName.Length
        $m.GetType().Equals('def'.Substring.GetType())
        $m.GetType().Equals('def'.Trim.GetType())
        $m.GetType().Namespace
        $c=$m.OverloadDefinitions
        $c.GetType().Name
        $c.Add('extra')
        $c.Count
        $m.OverloadDefinitions.Count
        $c.Remove('extra')
        $c.Count
        'Ƛİ'.ToLowerInvariant()
        'ſı'.ToUpperInvariant()
    "#
        ),
        [
            Value::Int32(940),
            Value::Boolean(true),
            Value::Boolean(false),
            text("System.Management.Automation"),
            text("Collection`1"),
            Value::Int32(3),
            Value::Int32(2),
            Value::Boolean(true),
            Value::Int32(2),
            text(if pwsh_runtime::ordinal_uppercase('ƛ') == 'Ƛ' {
                "ƛİ"
            } else {
                "Ƛİ"
            }),
            text("Sı")
        ]
    );
}

#[test]
fn dictionary_views_have_distinct_ownership_rules() {
    assert_eq!(
        values(
            "$d=@{}; $d.Keys.Equals($d.Keys); $d.Values.Equals($d.Values); $d.Keys.SyncRoot.Equals($d); $d=[ordered]@{a=3}; $d.Keys.Equals($d.Keys); $d.Keys.SyncRoot.Equals($d); $d.Keys.SyncRoot.Equals($d.Values.SyncRoot); $d.Keys.SyncRoot[0].Key; $d.Values.SyncRoot[0].Value"
        ),
        [
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::Boolean(false),
            Value::Boolean(true),
            text("a"),
            Value::Int32(3)
        ]
    );
}

#[test]
fn bound_indexer_preserves_numeric_key_identity() {
    assert_eq!(
        values(
            r#"$d=@{}; $d[1]=2; $d["1"]=3; $item=$d.Item; $item.Invoke(1); $item.InvokeSet(47,1); $d[1]; $d["1"]; $d.Remove(1); $d.Contains(1)"#
        ),
        [
            Value::Int32(2),
            Value::Int32(47),
            Value::Int32(3),
            Value::Boolean(false)
        ]
    );
}

#[test]
fn empty_pipeline_and_void_return_do_not_emit_null_records() {
    assert_eq!(
        values("function empty {}; $a=empty; $b=$a; $a.Count; $a; $b; $null; 31"),
        [Value::Int32(0), Value::Null, Value::Int32(31)]
    );
    assert_eq!(
        values("function empty {}; $a=empty; $b=$a,2; $b; $b[0]; $a | ForEach-Object {12}; 31"),
        [Value::Int32(2), Value::Int32(31)]
    );
    assert_eq!(
        values("$d=@{}; $m=$d.Add; $a=$m.Invoke(1,2); $a; 42"),
        [Value::Int32(42)]
    );
    assert_eq!(
        values("function empty {}; $d=@{}; $d['x']=empty; $d.x; $d['x']; $d.y=empty; $d.y; 42"),
        [Value::Null, Value::Int32(42)]
    );
}

#[test]
fn reflected_method_types_keep_array_brackets_and_respect_delegate_arity() {
    let script = "$a=[int[,,,,,,,,,,,,,,,,]]::new(1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1); $a.Get.GetType().FullName.Length; $b=[int[][]]::new(2);$b.Set.GetType().ToString()";
    assert_eq!(
        values(script),
        [
            Value::Int32(442),
            text(
                "System.Management.Automation.PSMethod`1[System.Management.Automation.MethodGroup`1[System.Func`3[System.Int32,System.Int32[],System.Management.Automation.VOID]]]"
            )
        ]
    );
}

#[test]
fn collection_search_uses_clr_equality_without_coercion() {
    assert_eq!(
        values(
            "$h=@{x=1.0d}; $h.ContainsValue(1.00d); $a=1.0d,5; $a.Contains(1.00d); $a.IndexOf(1.00d); $a.Contains(1); $a.IndexOf(5L); $b=$h,@{}; $b.Contains($h); $b.Contains(@{}); $n=[double]'NaN'; $c=$n,1; $c.IndexOf($n)"
        ),
        [
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Int32(0),
            Value::Boolean(false),
            Value::Int32(-1),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::Int32(0)
        ]
    );
}

#[test]
fn culture_equivalent_prefixes_keep_width_and_kana_positions() {
    assert_eq!(
        values(
            r#"
        $t = [cultureinfo]'tr-TR'
        'İａ'.StartsWith('iａ',$true,$t)
        'İａ'.Replace('iａ','!',$true,$t)
        'İａ'.StartsWith('ia',$true,$t)
        (1.25).ToString('F2',[cultureinfo]::new('fr_ZZ'))
    "#
        ),
        [
            Value::Boolean(true),
            text("!"),
            Value::Boolean(false),
            text("1,25")
        ]
    );
}
