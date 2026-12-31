//! Exercise host policy through the same public APIs as an embedding.
use pwsh_engine::CompiledScript;
use pwsh_engine::Error;
use pwsh_engine::ExecutionLimits;
use pwsh_engine::Resource;
use pwsh_engine::execute;
use pwsh_engine::invoke_bound;
use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Break;
use std::ops::ControlFlow::Continue;

fn items(n: usize) -> ExecutionLimits {
    ExecutionLimits {
        collection_items: Some(n),
        ..Default::default()
    }
}

fn strings(n: usize) -> ExecutionLimits {
    ExecutionLimits {
        string_units: Some(n),
        ..Default::default()
    }
}

fn evaluate(script: &str, limits: ExecutionLimits) -> Result<Vec<Value>, Error> {
    let mut session = Session::default();
    session.set_execution_limits(limits);
    let mut output = vec![];
    let result = run(&mut session, script, |r| {
        output.push(r.value().clone());
        Continue(())
    });
    assert_eq!(session.live_objects(), 0, "{script}");
    assert_eq!(result?, Continue(()));
    Ok(output)
}

fn rejected(script: &str, limits: ExecutionLimits, kind: Resource, n: u64) {
    match evaluate(script, limits) {
        Err(Error::ResourceLimit {
            resource,
            limit,
            span,
        }) => {
            assert_eq!((resource, limit), (kind, n), "{script}");
            assert!(!span.text(script).is_empty(), "{script}");
        }
        other => panic!("{script}: {other:?}"),
    }
}

#[test]
fn no_default_policy_on_repeated_text_ranges_or_arrays() {
    for source in [
        "('x' * 1048577).Length",
        "(1..1048577).Count",
        "([int[]]::new(1048577)).Length",
        "((,1) * 1048577).Length",
    ] {
        assert_eq!(
            evaluate(source, ExecutionLimits::default()).unwrap(),
            [Value::Int32(1_048_577)],
            "{source}"
        );
    }
}

#[test]
fn array_and_dictionary_growth_charge_real_items() {
    for script in [
        "(1,2,3)",
        "1,2 + 3",
        "(,1) * 3",
        "((1..3)).Count",
        "@(1; 2; 3)",
        "@(1; (2,3))",
        "@{a=1;b=2;c=3}",
        "[ordered]@{a=1}+@{b=2;c=3}",
        "$h=@{a=1;b=2}; $h.c=3",
        "$h=@{a=1;b=2}; $h['c']=3",
        "[char[]]'a😀'",
        "[int[]]::new(3)",
        "[int[,]]::new(1,3)",
        "function F {1;2;3}; $x=F",
        "$x=if(1){1;2;3}",
        "$x=1..3 | % { $_ }",
    ] {
        rejected(script, items(2), Resource::CollectionItems, 2);
        evaluate(script, items(3)).unwrap_or_else(|err| panic!("{script}: {err:?}"));
    }
    assert_eq!(
        evaluate("$h=@{a=1;b=2}; $h.A=4; $h['B']=5; $h.a; $h.b", items(2)).unwrap(),
        [Value::Int32(4), Value::Int32(5)]
    );
    assert_eq!(
        evaluate("(@()).Length; (@{}).Count; 42", items(0)).unwrap(),
        [0, 0, 42].map(Value::Int32)
    );
}

#[test]
fn preflight_jagged_allocations_and_preserve_aliases() {
    rejected(
        "[int[][]]::new(100000,100000)",
        items(200_000),
        Resource::CollectionItems,
        200_000,
    );
    for source in ["[int[][]]::new(2,2)", "[int[][]]@((1,2),(3,4))"] {
        rejected(source, items(5), Resource::CollectionItems, 5);
        evaluate(source, items(6)).unwrap();
    }
    // A repeat copies two handles, without recursively copying either graph.
    assert_eq!(
        evaluate(
            "$h=@{}; $h.self=$h; $x=(,$h)*2; $x[0].a=9; $x[1].self.a",
            items(2)
        )
        .unwrap(),
        [Value::Int32(9)]
    );
}

#[test]
fn string_budget_uses_utf16_and_includes_separators() {
    for script in [
        "'😀' * 2",
        "'ab' + 'cd'",
        "'a😀b'",
        "$OFS='--'; [string]('a','b')",
        "$OFS=''; 'aa' + ('b','c')",
    ] {
        rejected(script, strings(3), Resource::StringUnits, 3);
        evaluate(script, strings(4)).unwrap();
    }
    rejected(
        "$OFS='--'; '' + ('xx','yy')",
        strings(5),
        Resource::StringUnits,
        5,
    );
    assert_eq!(
        evaluate("'' * 100000000; 1", strings(0)).unwrap(),
        [Value::String("".into()), Value::Int32(1)]
    );
    assert_eq!(
        evaluate("'x'*4", items(0)).unwrap(),
        [Value::String("xxxx".into())]
    );
    assert_eq!(
        evaluate("(1,2).Length", strings(0)).unwrap(),
        [Value::Int32(2)]
    );
}

#[test]
fn no_limit_is_baked_into_the_compiled_program_or_shared_between_sessions() {
    let source = "$x=@{}; $y=if(1){'ab' * 3}; $y";
    let compiled = CompiledScript::parse(source).unwrap();
    let mut s = Session::default();
    let mut other = Session::default();
    s.set_execution_limits(strings(5));
    let err = compiled
        .execute(&mut s, &[], |_, _| panic!("partial assignment"))
        .unwrap_err();
    assert!(matches!(
        err,
        Error::ResourceLimit {
            resource: Resource::StringUnits,
            limit: 5,
            ..
        }
    ));
    assert!(err.stream_record().is_none());
    assert_eq!(s.live_objects(), 0);
    assert_eq!(s.execution_limits(), strings(5));
    assert_eq!(other.execution_limits(), ExecutionLimits::default());
    let mut seen = 0;
    for session in [&mut other, &mut s] {
        session.set_execution_limits(ExecutionLimits::default());
        let result = compiled
            .execute(session, &[], |_, _| {
                seen += 1;
                Continue(())
            })
            .unwrap();
        assert_eq!(result, Continue(()));
    }
    assert_eq!(seen, 2);
}

#[test]
fn steps_bound_silent_work_and_streamed_ranges_use_no_array_budget() {
    let mut session = Session::default();
    session.set_execution_limits(ExecutionLimits {
        steps: Some(12),
        ..items(0)
    });
    let mut seen = 0;
    let flow = execute(&mut session, "1..2147483647", &[], |_, _| {
        seen += 1;
        if seen == 3 { Break(()) } else { Continue(()) }
    })
    .unwrap();
    assert_eq!(flow, Break(()));
    for _ in 0..2 {
        let result = execute(
            &mut session,
            "1..1000000 | % { $a=@{} }",
            &[],
            |_, _| panic!(),
        );
        assert!(
            matches!(
                result,
                Err(Error::ResourceLimit {
                    resource: Resource::Steps,
                    limit: 12,
                    ..
                })
            ),
            "{result:?}"
        );
        assert_eq!(session.live_objects(), 0);
    }
    let compiled = CompiledScript::parse("1").unwrap();
    session.set_execution_limits(ExecutionLimits {
        steps: Some(0),
        ..Default::default()
    });
    assert_eq!(
        compiled
            .execute_until(&mut session, &[], || true, |_, _| panic!())
            .unwrap(),
        Break(())
    );
    assert!(matches!(
        compiled.execute(&mut session, &[], |_, _| panic!()),
        Err(Error::ResourceLimit {
            resource: Resource::Steps,
            limit: 0,
            ..
        })
    ));
}

#[test]
fn call_depth_counts_function_invocations_only() {
    let script = "function F($n) { if($n -gt 0){ F ($n - 1) } else { 42 } }; F 300";
    let depth = |n| ExecutionLimits {
        call_depth: Some(n),
        ..Default::default()
    };
    rejected(script, depth(300), Resource::CallDepth, 300);
    for limits in [depth(301), ExecutionLimits::default()] {
        assert_eq!(evaluate(script, limits).unwrap(), [Value::Int32(42)]);
    }
    assert_eq!(
        evaluate("function F {1}; 1 | % { F }", depth(1)).unwrap(),
        [Value::Int32(1)]
    );
    assert_eq!(
        evaluate("1 | % { $_ }", depth(0)).unwrap(),
        [Value::Int32(1)]
    );
    rejected("function F { F }; F", depth(0), Resource::CallDepth, 0);
}

#[test]
fn limits_apply_to_conversions_input_and_retained_calls() {
    let bits = ExecutionLimits {
        big_integer_bits: Some(3),
        ..Default::default()
    };
    for source in ["8n", "[bigint]'8'", "[bigint[]](7,8)"] {
        rejected(source, bits, Resource::BigIntegerBits, 3);
    }
    let mut s = Session::default();
    let mut method = None;
    let _ = run(&mut s, "'x'.PadLeft", |record| {
        method = Some(record);
        Continue(())
    })
    .unwrap();
    let method = method.unwrap();
    s.set_execution_limits(strings(3));
    assert!(matches!(
        invoke_bound(&mut s, &method, &[Value::Int32(4)]),
        Err(Error::ResourceLimit {
            resource: Resource::StringUnits,
            ..
        })
    ));
    assert!(matches!(
        execute(&mut s, "process { $_ }", &["😀😀".into()], |_, _| panic!()),
        Err(Error::ResourceLimit {
            resource: Resource::StringUnits,
            ..
        })
    ));
    s.set_execution_limits(strings(4));
    assert_eq!(
        *invoke_bound(&mut s, &method, &[Value::Int32(4)])
            .unwrap()
            .unwrap()
            .value(),
        Value::String("   x".into())
    );
}

#[test]
fn assignments_and_bound_parameters_check_converted_text() {
    for script in [
        "$h=@{}; $h.abcde=1; $h.Count",
        "$s='a'.ToUpper.OverloadDefinitions; $s[0]=12345; 1",
        "''.StartsWith(12345, $false, $null)",
        "$x=[runtime.serialization.serializationinfo]::new([int],[runtime.serialization.formatterconverter]::new()); $x.FullTypeName=12345; 1",
        "$x=[runtime.serialization.serializationinfo]::new([int],[runtime.serialization.formatterconverter]::new()); $x.AddValue(12345,1); 1",
        "[int].GetMethod(12345)",
        "[int].GetProperty(12345)",
        "[int].GetField(12345)",
        "[int].GetMember(12345)",
        "[int].InvokeMember(12345,256,$null,$null,$null)",
        "Write-Warning 12345",
        "Write-Progress 12345",
        "Write-Error 12345",
        "throw 12345",
    ] {
        rejected(script, strings(4), Resource::StringUnits, 4);
    }
}

#[test]
fn empty_layers_and_duplicate_keys_do_not_grow_collections() {
    for (script, n) in [
        ("[int[][]]::new(0,4).Length", 0),
        ("[int[][][]]::new(1,0,4).Length", 1),
    ] {
        assert_eq!(
            evaluate(script, items(n)).unwrap(),
            [Value::Int32(n as i32)]
        );
    }
    for (script, id) in [
        ("$k='a';@{$k=1;a=2}", "DuplicateKeyInHashLiteral"),
        ("@{$null=1;b=2}", "InvalidNullKey"),
    ] {
        assert_eq!(
            evaluate(script, items(1))
                .unwrap_err()
                .stream_record()
                .unwrap()
                .0,
            id
        );
    }
    let err = evaluate("@{a=1} + @{A=2}", items(1)).unwrap_err();
    assert_eq!(err.stream_record().unwrap().0, "System.ArgumentException");
}

#[test]
fn nested_returns_release_independent_captures_in_order() {
    let source = "function F { $x=if(1){1; $y=if(1){2;return 3}} }; F";
    assert_eq!(
        evaluate(source, items(1)).unwrap(),
        [1, 2, 3].map(Value::Int32)
    );
}

#[test]
fn shared_subtrees_preserve_output_without_expanding_misses() {
    let script = format!("$a=@{{}}; {} $a.unknown", "$a=,$a * 2;".repeat(36));
    assert_eq!(evaluate(&script, items(2)).unwrap(), [Value::Null]);
    let script = format!("$a=@{{foo=@()}}; {} $a.foo", "$a=,$a * 2;".repeat(36));
    assert_eq!(evaluate(&script, items(2)).unwrap(), [Value::Null]);
    let script = "$a=@{foo=7}; $a=,$a * 2; $a=,$a * 2; $a.foo";
    assert_eq!(
        evaluate(script, items(4)).unwrap(),
        [7, 7, 7, 7].map(Value::Int32)
    );
    rejected(script, items(3), Resource::CollectionItems, 3);
}

#[test]
fn character_overloads_do_not_charge_a_decimal_string() {
    assert_eq!(
        evaluate("'〹'.Contains(12345); '〹'.StartsWith(12345)", strings(1)).unwrap(),
        [Value::Boolean(true), Value::Boolean(true)]
    );
}

#[test]
fn member_enumeration_checks_each_projected_value() {
    for s in [
        "([int],[long]).Name.Count",
        "([int],[long]).FullName.Count",
        "[int].GetMethods().Name.Count",
    ] {
        rejected(s, strings(1), Resource::StringUnits, 1);
    }
}

#[test]
fn reflection_keeps_nested_signatures_shared_until_text_is_requested() {
    let source = format!(
        "$p=[int]; {} ",
        "$p=$p.MakeFunctionPointerType([type[]]@($p,$p));".repeat(64)
    );
    let probes = "$p.GetFunctionPointerReturnType().IsFunctionPointer; $p.GetFunctionPointerParameterTypes().Length; $p.GetFunctionPointerParameterTypes()[0].Equals($p.GetFunctionPointerReturnType()); $p.MakeArrayType().GetElementType().Equals($p)";
    assert_eq!(
        evaluate(&format!("{source}{probes}"), strings(0)).unwrap(),
        [
            Value::Boolean(true),
            Value::Int32(2),
            Value::Boolean(true),
            Value::Boolean(true)
        ]
    );
    rejected(
        &format!("{source}$p.ToString()"),
        strings(100),
        Resource::StringUnits,
        100,
    );
    let source = "$p=[int].MakeFunctionPointerType([type[]]@([int],[int])); $p.ToString()";
    assert_eq!(
        evaluate(source, strings(40)).unwrap(),
        [Value::String(
            "System.Int32(System.Int32, System.Int32)".into()
        )]
    );
    rejected(source, strings(39), Resource::StringUnits, 39);
}

#[test]
fn branching_generic_types_do_not_expand_their_names_on_construction() {
    let source = format!(
        "$d=[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition(); $a=[string]; {} ",
        "$a=$d.MakeGenericType($a,$a);".repeat(64)
    );
    let check = "$a.GetGenericArguments().Length; $a.GetGenericArguments()[0].Equals($a.GetGenericArguments()[1]); $a.GenericTypeArguments.Length; $a.GetGenericTypeDefinition().Equals($d); $a.IsConstructedGenericType";
    assert_eq!(
        evaluate(&format!("{source}{check}"), strings(0)).unwrap(),
        [
            Value::Int32(2),
            Value::Boolean(true),
            Value::Int32(2),
            Value::Boolean(true),
            Value::Boolean(true)
        ]
    );
    rejected(
        &format!("{source}[string]$a"),
        strings(500),
        Resource::StringUnits,
        500,
    );
    for property in ["ToString()", "FullName", "AssemblyQualifiedName"] {
        rejected(
            &format!("{source}$a.{property}"),
            strings(500),
            Resource::StringUnits,
            500,
        );
    }
}

#[test]
fn command_and_aggregate_type_arguments_use_different_spellings() {
    use pwsh_engine::Event;
    let prefix = "$a=[Collections.Generic.IAlternateEqualityComparer[string,string]];";
    let name =
        "System.Collections.Generic.IAlternateEqualityComparer`2[System.String,System.String]";
    let joined = format!("{name} {name}");
    let script = format!("{prefix}[string]($a,$a)");
    assert_eq!(
        evaluate(&script, strings(joined.len())).unwrap(),
        [Value::String(joined.as_str().into())]
    );
    rejected(
        &script,
        strings(joined.len() - 1),
        Resource::StringUnits,
        joined.len() as u64 - 1,
    );
    let warning = "System.Collections.Generic.IAlternateEqualityComparer[string,string]";
    let script = format!("{prefix}Write-Warning $a");
    let mut session = Session::default();
    session.set_execution_limits(strings(warning.len()));
    let mut warnings = Vec::new();
    let flow = execute(&mut session, &script, &[], |_, event| {
        let Event::Warning(message) = event else {
            panic!()
        };
        warnings.push(message);
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    assert_eq!(warnings, [warning]);
    rejected(
        &script,
        strings(warning.len() - 1),
        Resource::StringUnits,
        warning.len() as u64 - 1,
    );
}

#[test]
fn parse_policy_precedes_execution_and_does_not_apply_to_already_compiled_code() {
    use pwsh_engine::ParseLimits;
    use pwsh_engine::ParseResource;
    let mut session = Session::default();
    for (source, limits, resource) in [
        (
            "1; (2)",
            ParseLimits {
                grammar_depth: Some(0),
                ..Default::default()
            },
            ParseResource::GrammarDepth,
        ),
        (
            "1; [int]",
            ParseLimits {
                type_depth: Some(0),
                ..Default::default()
            },
            ParseResource::TypeDepth,
        ),
        (
            "1",
            ParseLimits {
                input_bytes: Some(0),
                ..Default::default()
            },
            ParseResource::InputBytes,
        ),
    ] {
        session.set_parse_limits(limits);
        assert_eq!(session.parse_limits(), limits);
        for result in [
            CompiledScript::parse_with_limits(source, limits).map(|_| ()),
            run(&mut session, source, |_| panic!("partial output")).map(|_| ()),
        ] {
            assert!(
                matches!(result,Err(Error::ResourceLimit {resource:Resource::Parse(kind),limit:0,span}) if kind==resource && span.end<=source.len()),
                "{result:?}"
            );
        }
        assert_eq!(session.live_objects(), 0);
    }
    let compiled = CompiledScript::parse("1").unwrap();
    let mut count = 0;
    assert_eq!(
        compiled
            .execute(&mut session, &[], |_, _| {
                count += 1;
                Continue(())
            })
            .unwrap(),
        Continue(())
    );
    assert_eq!(count, 1);
    session.set_parse_limits(ParseLimits::default());
    assert_eq!(
        run(&mut session, "1", |_| Continue(())).unwrap(),
        Continue(())
    );
}

#[test]
fn jagged_type_literals_reach_binding_unless_the_host_restricts_them() {
    use pwsh_engine::ParseLimits;
    use pwsh_engine::ParseResource;
    let suffix = "[]".repeat(256);
    let source = format!("[int{suffix}].GetElementType().MakeArrayType().FullName");
    let expected = vec![Value::String(format!("System.Int32{suffix}").into())];
    assert_eq!(
        evaluate(&source, ExecutionLimits::default()).unwrap(),
        expected
    );
    let mut session = Session::default();
    let mut policy = ParseLimits {
        type_depth: Some(256),
        ..Default::default()
    };
    session.set_parse_limits(policy);
    assert!(matches!(
        run(&mut session, &source, |_| panic!("unexpected output")),
        Err(Error::ResourceLimit {
            resource: Resource::Parse(ParseResource::TypeDepth),
            limit: 256,
            ..
        })
    ));
    policy.type_depth = Some(257);
    session.set_parse_limits(policy);
    let mut out = vec![];
    let result = run(&mut session, &source, |r| {
        out.push(r.value().clone());
        Continue(())
    })
    .unwrap();
    assert_eq!(result, Continue(()));
    assert_eq!(out, expected);
}
