use pwsh_ast::BlockKind;
use pwsh_ast::Builder;
use pwsh_ast::Constant;
use pwsh_ast::Node;
use pwsh_ast::ParseResult;
use pwsh_ast::Span;
use pwsh_engine::CompiledScript;
use pwsh_engine::Error;
use pwsh_engine::Event;
use pwsh_engine::compile;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Break;
use std::ops::ControlFlow::Continue;

fn collect(script: &CompiledScript, session: &mut Session, input: &[String]) -> Vec<Value> {
    let mut values = Vec::new();
    assert_eq!(
        script
            .execute(session, input, |_, e| {
                let Event::Success(v) = e else {
                    panic!("{e:?}")
                };
                values.push(v.value().clone());
                Continue(())
            })
            .unwrap(),
        Continue(())
    );
    values
}

fn scalars(source: &str) -> Vec<Value> {
    collect(
        &CompiledScript::parse(source).unwrap(),
        &mut Session::default(),
        &[],
    )
}

// The source intentionally differs from the decoded value. Reading it again
// would produce a different answer, even if the parser used identical options.
fn synthetic(expression: Node) -> ParseResult {
    let mut b = Builder::new("99");
    let span = Span::new(0, 2);
    let expression = b.add(span, expression).unwrap();
    let command = b
        .add(
            span,
            Node::CommandExpression {
                expression,
                redirections: vec![],
            },
        )
        .unwrap();
    let pipeline = b
        .add(
            span,
            Node::Pipeline {
                pipeline_elements: vec![command],
                background: false,
            },
        )
        .unwrap();
    let end = b
        .add(
            span,
            Node::NamedBlock {
                traps: None,
                statements: vec![pipeline],
                block_kind: BlockKind::End,
                unnamed: true,
            },
        )
        .unwrap();
    let root = b
        .add(
            span,
            Node::ScriptBlock {
                using_statements: vec![],
                attributes: vec![],
                param_block: None,
                dynamic_param_block: None,
                begin_block: None,
                process_block: None,
                end_block: Some(end),
                clean_block: None,
                requirements: None,
            },
        )
        .unwrap();
    ParseResult {
        ast: b.finish(root).unwrap(),
        errors: vec![],
    }
}

#[test]
fn consumes_decoded_literals_and_rejects_recovery_even_without_diagnostics() {
    let tree = synthetic(Node::ConstantExpression {
        value: Constant {
            type_name: "System.Int64".into(),
            value: "14".into(),
        },
    });
    let script = compile(tree).unwrap();
    assert_eq!(script.source(), "99");
    assert_eq!(
        collect(&script, &mut Session::default(), &[]),
        [Value::Int64(14)]
    );
    let invalid = synthetic(Node::ErrorExpression { nested_ast: None });
    assert!(matches!(compile(invalid), Err(Error::Parse(span)) if span == Span::new(0, 2)));
    let error = pwsh_engine::execute(
        &mut Session::default(),
        "42; if ($false) { 1 + }",
        &[],
        |_, _| panic!("executed a prefix"),
    );
    assert!(matches!(error, Err(Error::Parse(_))));
}

#[test]
fn reuse_after_failure_does_not_leak_variables_or_heap_objects() {
    let source = r#"
        process {
            if ($seen) { throw 'leak' }
            $seen = @{}
            $seen.self = $seen
            if ($_ -eq 'stop') { throw 'stop' }
            $_
        }"#;
    let program = compile(pwsh_ast::parse(source)).unwrap();
    let mut session = Session::default();
    for word in ["first", "second"] {
        let error = program.execute(&mut session, &["stop".into()], |_, _| {
            panic!("unexpected record")
        });
        assert!(matches!(error, Err(Error::Throw { ref id, .. }) if id == "stop"));
        drop(error);
        assert_eq!(session.live_objects(), 0);
        assert_eq!(
            collect(&program, &mut session, &[word.into()]),
            [Value::String(word.into())]
        );
        assert_eq!(session.live_objects(), 0);
    }
    assert_eq!(
        collect(&program, &mut Session::default(), &["fresh".into()]),
        [Value::String("fresh".into())]
    );
}

#[test]
fn cancellation_before_output_and_during_a_range_releases_the_frame() {
    let mut session = Session::default();
    let script =
        CompiledScript::parse("$a=@{}; $a.self=$a; if ($true) { 1..2147483647 }; throw 'late'")
            .unwrap();
    let mut polls = 0;
    assert_eq!(
        script
            .execute_until(
                &mut session,
                &[],
                || {
                    polls += 1;
                    polls == 3
                },
                |_, _| panic!()
            )
            .unwrap(),
        Break(())
    );
    assert_eq!(session.live_objects(), 0);
    let mut records = 0;
    assert_eq!(
        script
            .execute(&mut session, &[], |_, e| {
                records += 1;
                let Event::Success(v) = e else { panic!() };
                assert_eq!(*v.value(), Value::Int32(records));
                if records == 3 {
                    Break(())
                } else {
                    Continue(())
                }
            })
            .unwrap(),
        Break(())
    );
    assert_eq!(session.live_objects(), 0);
    assert_eq!(records, 3);
    assert_eq!(
        collect(&CompiledScript::parse("42").unwrap(), &mut session, &[]),
        [Value::Int32(42)]
    );
}

#[test]
fn unsupported_operations_keep_original_byte_extents_and_dead_arms_are_skipped() {
    for (expr, text) in [
        ("1 -ShL 2", "-ShL"),
        ("$a += 1", "+="),
        ("$env:PATH", "$env:PATH"),
        ("1 -like 2", "-like"),
    ] {
        let script = CompiledScript::parse(&format!("$s = '雪'; if ($true) {{ {expr} }}")).unwrap();
        let Err(Error::Unsupported(span)) =
            script.execute(&mut Session::default(), &[], |_, _| panic!())
        else {
            panic!("{expr}")
        };
        assert_eq!(span.text(script.source()), text);
    }
    assert_eq!(
        scalars("if (0) { 1 -shl 2 } elseif (2 –IEq 2) { 7 } elseif ($env:PATH) { 1 }"),
        [Value::Int32(7)]
    );
}

#[test]
fn branch_collectors_nest_preserve_scope_and_unwind_on_return() {
    assert_eq!(
        scalars("$x = if (1) { $y = if (0) { 4 } else { 1; 2 }; $y; 3 }; $x; $y"),
        [1, 2, 3, 1, 2].map(Value::Int32)
    );
    assert_eq!(
        scalars("function F { if ($true) { if ($true) {return 9}; 8 }; 7 }; F; 6"),
        [Value::Int32(9), Value::Int32(6)]
    );
    assert_eq!(
        scalars("$a = 42; $a = if ($false) { 0 }; $a; 1"),
        [Value::Int32(1)]
    );
    assert_eq!(
        scalars("$a = if (1) { @{n=42}; 1..100 | ForEach-Object { $null = @{} } }; $a.n"),
        [Value::Int32(42)]
    );
}

#[test]
fn signed_bounds_fractional_results_and_comparisons() {
    assert_eq!(
        scalars(
            "-2147483648 / -1; -2147483648 % -1; 5L / 2; 4L / 2; -7 % 2; 4294967295u + 1; 1uy + 2uy"
        ),
        [
            Value::Double(2147483648.0),
            Value::Int32(0),
            Value::Double(2.5),
            Value::Int64(2),
            Value::Int32(-1),
            Value::Double(4294967296.0),
            Value::Int32(3)
        ]
    );
    assert_eq!(
        scalars(
            "$a = 9007199254740993L; $a -gt 9007199254740992L; $a -ne 1; -1 -lt $null; $null -lt 0; !0; -not $false; 'A' -cne 'a'; 'A' -ieq 'a'"
        ),
        [true; 8].map(Value::Boolean)
    );
    assert_eq!(
        scalars("3..1; 2147483646..2147483647; -2147483647..-2147483648"),
        [3, 2, 1, 2147483646, 2147483647, -2147483647, -2147483648].map(Value::Int32)
    );
}

#[test]
fn streaming_and_materialized_ranges_use_identical_endpoint_rules() {
    for (expr, expected) in [
        ("3L..1L", [3, 2, 1].map(Value::Int32)),
        ("'1'..'3'", [1, 2, 3].map(Value::Int32)),
        ("'c'..'a'", [99, 98, 97].map(Value::Char)),
        ("[char]49..[char]51", [49, 50, 51].map(Value::Char)),
    ] {
        assert_eq!(scalars(expr), expected);
        assert_eq!(scalars(&format!("$r = {expr}; $r")), expected);
    }
    for (source, id) in [
        ("2147483648L..2", "System.OverflowException"),
        ("'abc'..2", "System.FormatException"),
    ] {
        let err = pwsh_engine::run(&mut Session::default(), source, |_| panic!()).unwrap_err();
        assert!(
            matches!(err, Error::Invocation { id: actual, span, .. } if id == actual && span.text(source) == source)
        );
    }
}

#[test]
fn long_arithmetic_chains_compile_execute_and_drop_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let source = format!("$x = 0{}; if ($x -eq 8192) {{ $x }}", " + 1".repeat(8192));
            assert_eq!(scalars(&source), [Value::Int32(8192)]);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn numeric_and_text_left_operands_select_different_operations() {
    assert_eq!(
        scalars("1 + '2'; '1' + 2; 1 -lt '1.4'; 1 -eq 'abc'; 1 -eq '01'; '01' -eq 1"),
        [
            Value::Int32(3),
            Value::String("12".into()),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Boolean(false)
        ]
    );
}

#[test]
fn interrupted_assignments_flush_to_the_caller_only_on_control_transfer() {
    let source = r#"
        function F {
            $x = if (1) { 1; $y = if (1) { 2; return 3 }; 4 }
            5
        }
        F | ForEach-Object { $_ * 2 }"#;
    assert_eq!(scalars(source), [2, 4, 6].map(Value::Int32));
    let mut records = vec![];
    let mut session = Session::default();
    let result = pwsh_engine::run(&mut session, "$x = if (1) { 7; exit 9 }", |value| {
        records.push(value.value().clone());
        Continue(())
    });
    assert!(matches!(result, Err(Error::Exit(9))));
    assert_eq!(records, [Value::Int32(7)]);
    let result = pwsh_engine::run(
        &mut session,
        "$x = if (1) { 7; throw 'stop' }",
        |_| panic!(),
    );
    assert!(matches!(result, Err(Error::Throw { .. })));
}

#[test]
fn repetition_preserves_text_and_checks_the_count_before_allocation() {
    assert_eq!(
        scalars("'2' * 3; 2 * '3'; '雪🌍' * 2.5; '' * 2147483647; 'x' * 0; 'x' * '2'"),
        [
            Value::String("222".into()),
            Value::Int32(6),
            Value::String("雪🌍雪🌍".into()),
            Value::String("".into()),
            Value::String("".into()),
            Value::String("xx".into()),
        ]
    );
    assert_eq!(
        scalars("([string][char]0xd800) * 2"),
        [Value::from_utf16(&[0xd800, 0xd800])]
    );
    for (script, id) in [
        ("'' * -1", "System.ArgumentOutOfRangeException"),
        ("'x' * 'bad'", "InvalidCastFromStringToInteger"),
        ("'x' * 2147483648L", "InvalidCastIConvertible"),
    ] {
        let err = pwsh_engine::run(&mut Session::default(), script, |_| panic!()).unwrap_err();
        assert!(
            matches!(err, Error::Invocation { id: actual, span, .. } if id == actual && span.text(script) == script)
        );
    }
    assert!(matches!(
        pwsh_engine::run(&mut Session::default(), "'x' * 2147483647", |_| panic!()),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn promotion_never_changes_the_magnitude_of_an_integer() {
    let values = scalars(
        "$u = 9007199254740993ul; -$u; 0 - $u; -(-$u); $u + (-$u); $m = 18446744073709551615ul; -$m; $m + 2ul",
    );
    for (value, expected) in values.iter().zip([
        "-9007199254740993",
        "-9007199254740993",
        "9007199254740993",
        "0",
        "-18446744073709551615",
        "18446744073709551617",
    ]) {
        let Value::Decimal(number) = value else {
            panic!("{value:?}")
        };
        assert_eq!(number.to_string(), expected);
    }
    assert_eq!(values.len(), 6);
    assert_eq!(
        scalars("$a=9007199254740992ul; -$a; $b=9007199254740994ul; -$b; $c=0ul; -$c; $d=1u; -$d"),
        [
            Value::Double(-9007199254740992.),
            Value::Double(-9007199254740994.),
            Value::UInt64(0),
            Value::Double(-1.)
        ]
    );
    let result = pwsh_engine::run(
        &mut Session::default(),
        "$x=18446744073709551615ul; $x * $x",
        |_| panic!(),
    );
    assert!(matches!(
        result,
        Err(Error::Invocation {
            id: "System.OverflowException",
            ..
        })
    ));
}

#[test]
fn null_addition_preserves_the_right_operand_and_mixed_division_is_decimal() {
    assert_eq!(
        scalars("$null + '2'; $missing + 'two'; $null + 1uy; $null + $null; $null + $false"),
        [
            Value::String("2".into()),
            Value::String("two".into()),
            Value::Byte(1),
            Value::Null,
            Value::Boolean(false)
        ]
    );
    let decimals = scalars(
        "9007199254740993ul / -2; 1ul / -2; -1 / 6ul; (1ul / -2) * 3; 18446744073709551615ul / -13; 1.00d / 2",
    );
    assert_eq!(decimals.len(), 6);
    for (v, expected) in decimals.iter().zip([
        "-4503599627370496.5",
        "-0.5",
        "-0.1666666666666666666666666667",
        "-1.5",
        "-1418980313362273201.1538461538",
        "0.50",
    ]) {
        let Value::Decimal(number) = v else {
            panic!("{v:?}")
        };
        assert_eq!(number.to_string(), expected);
    }
}

#[test]
fn scalar_comparisons_dispatch_by_left_type_and_preserve_unordered_results() {
    assert_eq!(
        scalars(
            "[char]'a' -eq 'A'; [char]'a' -ceq 'A'; [char]'a' -eq '97'; [char]'a' -eq 97; [char]'a' -gt 'A'; [char]'a' -eq [char]'A'"
        ),
        [true, false, false, true, true, true].map(Value::Boolean)
    );
    assert_eq!(
        scalars(
            "$n=0.0/0.0; $n -eq $n; $n -ne $n; $n -ge 0; 1 -gt $n; $n -lt $null; $n -le $n; 42"
        ),
        [
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::Boolean(false),
            Value::Boolean(false),
            Value::Boolean(false),
            Value::Int32(42)
        ]
    );
    assert_eq!(
        scalars("$null -lt '-1'; '-1' -gt $null; $null -lt -1; -1 -gt $null"),
        [true, true, false, false].map(Value::Boolean)
    );
    assert_eq!(
        scalars("$null * 3; 3 * $null; $missing * 'text'"),
        [Value::Null, Value::Int32(0), Value::Null]
    );
}

#[test]
fn decimal_precedence_is_symmetric_for_arithmetic_and_comparison() {
    let results = scalars(
        "9007199254740993d + 0.0; 0.0 + 9007199254740993d; 0.1d + 0.2; 9007199254740993d -eq 9007199254740992.0; 0.1 -eq 0.1d",
    );
    let [
        Value::Decimal(a),
        Value::Decimal(b),
        Value::Decimal(c),
        Value::Boolean(false),
        Value::Boolean(false),
    ] = results.as_slice()
    else {
        panic!("{results:?}")
    };
    assert_eq!(a.to_string(), "9007199254740993");
    assert_eq!(a, b);
    assert_eq!(c.to_string(), "0.3000000000000000111022302463");
}

#[test]
fn nested_exit_releases_caller_collectors_in_pipeline_order() {
    for (source, expected) in [
        (
            "function F { 2; exit 3 }; $x = if ($true) { 1; F; 99 }; 100",
            vec![1, 2],
        ),
        ("function F { 2; exit 3 }; $x = F", vec![2]),
        (
            "function F { 2; exit 3 }; $x = if (1) { 1; $a = F }",
            vec![1, 2],
        ),
        (
            "$x = if (1) { 1; 2,3 | ForEach-Object { $_; exit 3 } }",
            vec![1, 2],
        ),
        (
            "function F { 2; exit 3 }; function G { $y = if (1) { 1; F } }; G | ForEach-Object { $_ * 10 }",
            vec![10, 20],
        ),
        (
            "function F { $y = if (1) { 2; exit 3 } }; $x = if (1) { 1; F | ForEach-Object { $_ * 10 } }",
            vec![1, 20],
        ),
    ] {
        let mut records = vec![];
        let result = pwsh_engine::run(&mut Session::default(), source, |value| {
            records.push(value.value().clone());
            Continue(())
        });
        assert!(
            matches!(result, Err(Error::Exit(3))),
            "{source}: {result:?}"
        );
        assert_eq!(
            records,
            expected.into_iter().map(Value::Int32).collect::<Vec<_>>(),
            "{source}"
        );
    }
}

#[test]
fn nested_exit_honors_cancellation_and_throw_discards_collectors() {
    let mut session = Session::default();
    let mut seen = vec![];
    let result = pwsh_engine::run(
        &mut session,
        "function F { 2; exit 3 }; $x = if (1) { 1; F }",
        |value| {
            seen.push(value.value().clone());
            Break(())
        },
    );
    assert_eq!(result.unwrap(), Break(()));
    assert_eq!(seen, [Value::Int32(1)]);
    let result = pwsh_engine::run(
        &mut session,
        "function F { 2; throw 'stop' }; $x = if (1) { 1; F }",
        |_| panic!(),
    );
    assert!(matches!(result, Err(Error::Throw { .. })));
    assert_eq!(
        scalars("function F { 2; return 3 }; $x = if (1) { 1; F }; 4; $x"),
        [4, 1, 2, 3].map(Value::Int32)
    );
}

#[test]
fn comparisons_filter_left_collections_and_keep_the_original_elements() {
    assert_eq!(
        scalars("@('a','b','A') -eq 'a'; @('a','b','A') -ceq 'a'"),
        ["a", "A", "a"].map(|s| Value::String(s.into()))
    );
    assert_eq!(
        scalars("@(1,$null,2) -ne $null; @(1,$null,2) -eq $null"),
        [Value::Int32(1), Value::Int32(2), Value::Null]
    );
    assert_eq!(
        scalars("1,2,3 -gt 1; 1,2,3 -le 2"),
        [2, 3, 1, 2].map(Value::Int32)
    );
    assert_eq!(
        scalars("if (@('a','b') -eq 'a') { 1 }; if (@(0,1) -eq 0) { 2 }; if (@(1,2) -eq 3) { 3 }"),
        [Value::Int32(1)]
    );
    assert_eq!(
        scalars("$a = @(1,2) -eq '1'; $a.Length; $a[0]; $b = @(1,2) -eq 4; $b.Length"),
        [1, 1, 0].map(Value::Int32)
    );
}

#[test]
fn enum_comparisons_bind_names_before_numeric_strings() {
    for (right, expected) in [
        ("-eq 'Continue'", true),
        ("-ceq 'continue'", true),
        ("-eq 'Cont'", true),
        ("-gt 'Stop'", true),
        ("-eq '2'", true),
        ("-eq '2.0'", true),
        ("-lt '9'", true),
        ("-ne 'invalid'", true),
        ("-eq 'invalid'", false),
        ("-eq 'S'", false),
    ] {
        assert_eq!(
            scalars(&format!("$ErrorActionPreference {right}")),
            [Value::Boolean(expected)],
            "{right}"
        );
    }
    assert_eq!(
        scalars("[DayOfWeek]::Tuesday -eq 'Tuesday'"),
        [Value::Boolean(true)]
    );
    let error = pwsh_engine::run(
        &mut Session::default(),
        "$ErrorActionPreference -gt 'invalid'",
        |_| panic!(),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        Error::Invocation {
            id: "SubstringDisambiguationEnumParseThrewAnException",
            ..
        }
    ));
}

#[test]
fn character_multiplication_is_directional() {
    let source = "[char]'a' * 2";
    let err = pwsh_engine::run(&mut Session::default(), source, |_| panic!()).unwrap_err();
    assert!(
        matches!(err,Error::Invocation{id:"NotADefinedOperationForType",span,message} if span.text(source)==source && message=="The operation '[System.Char] * [System.Int32]' is not defined.")
    );
    assert_eq!(scalars("2 * [char]'a'"), [Value::Int32(194)]);
    assert_eq!(scalars("[char]'a' * 2d"), scalars("194d"));
}

#[test]
fn range_character_detection_uses_decimal_digit_category() {
    for expr in ["'١'..'٣'", "'１'..'３'", "'a'..'٣'"] {
        for source in [expr.to_owned(), format!("$r = {expr}; $r")] {
            let err = pwsh_engine::run(&mut Session::default(), &source, |_| panic!()).unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::Invocation {
                        id: "System.FormatException",
                        ..
                    }
                ),
                "{expr}: {err:?}"
            );
        }
    }
    assert_eq!(
        scalars("[char]'١'..[char]'٣'; '²'..'³'"),
        ['١', '٢', '٣', '²', '³'].map(|c| Value::Char(c as u16))
    );
}

#[test]
fn failed_exit_expression_leaves_the_callers_assignment_active() {
    let source = "function F { 2; exit (1/0); 4 }; $x = if (1) { 1; F; 5 }; 6; $x";
    let mut records = vec![];
    let result = pwsh_engine::run_with_streams(&mut Session::default(), source, |event| {
        records.push(match event {
            Ok(record) => Some(record.value().clone()),
            Err(Error::Invocation {
                id: "RuntimeException",
                ..
            }) => None,
            other => panic!("{other:?}"),
        });
        Continue(())
    });
    assert_eq!(result.unwrap(), Continue(()));
    assert_eq!(
        records,
        [None, Some(6), Some(1), Some(2), Some(4), Some(5)].map(|n| n.map(Value::Int32))
    );
}

#[test]
fn collection_filters_handle_cursors_and_do_not_recurse_into_cycles() {
    assert_eq!(
        scalars("$a=1,2,3; $e=$a.GetEnumerator(); $e -gt 1; $e.MoveNext()"),
        [Value::Int32(2), Value::Int32(3), Value::Boolean(false)]
    );
    assert_eq!(
        scalars("$a=1,2; $a[0]=$a; $same=$a -eq $a; $same.Length; $a -ne $a"),
        [1, 2].map(Value::Int32)
    );
}

#[test]
fn repetition_preserves_array_types_and_shallow_identity() {
    use Value::Int32;
    use Value::String;
    assert_eq!(
        scalars(
            "$a=[int[]](1,2); $b=$a * 1; $b[0]=7; $a[0]; $c=$a * 2; $c.GetType().Name; $c[0]=9; $a[0]; $c; ($a*0).GetType().Name"
        ),
        [
            Int32(7),
            String("Int32[]".into()),
            Int32(7),
            Int32(9),
            Int32(2),
            Int32(7),
            Int32(2),
            String("Int32[]".into())
        ]
    );
    assert_eq!(
        scalars(
            "$a=@(1,2); $b=,$a * '2.5'; $b[0][1]=4; $b[1][1]; $a[1]; ($a+$null).Length; ($a+@{a=3})[2].a"
        ),
        [4, 4, 3, 3].map(Int32)
    );
    assert_eq!(
        scalars("$a=@(1,2); $a+$a.GetEnumerator()"),
        [1, 2, 1, 2].map(Int32)
    );
    assert_eq!(scalars("(@() * 4294967295u).Length"), [Int32(0)]);
}

#[test]
fn merging_enumerates_keys_and_reads_values_from_the_index() {
    use Value::Int32;
    use Value::String;
    assert_eq!(
        scalars(
            "$a=[ordered]@{A=@(1,2)}; $b=$a+@{B=3}; $b.A[0]=8; $a.A[0]; $b.Keys; $b.GetType().Name; (@{}+$a).GetType().Name"
        ),
        [
            Int32(8),
            String("A".into()),
            String("B".into()),
            String("OrderedDictionary".into()),
            String("Hashtable".into())
        ]
    );
    assert_eq!(
        scalars(
            "$h=[ordered]@{A=2}; $h.Keys.SyncRoot[0].set_Value('new'); ($h+@{}).A; $h.Keys.SyncRoot[0].set_Key('new'); ($h+@{}).new"
        ),
        [Int32(2), Value::Null]
    );
}

fn operation_error(script: &str, id: &str, detail: &str) {
    let error = pwsh_engine::run(&mut Session::default(), script, |_| Continue(())).unwrap_err();
    assert!(
        matches!(&error, Error::Invocation {id:actual,message,..} if *actual==id && message.contains(detail)),
        "{script} {error:?}"
    );
}

#[test]
fn merge_rejects_equivalent_keys_and_invalid_backing_entries() {
    for script in [
        "@{'é'=1}+@{'é'=2}",
        "[ordered]@{a=1}+@{A=2}",
        "@{A=1}+[ordered]@{a=2}",
    ] {
        operation_error(script, "System.ArgumentException", "Key being added");
    }
    for (script, id, message) in [
        (
            "$h=[ordered]@{}; $h.Keys.SyncRoot.Add(42); $h+@{}",
            "System.InvalidCastException",
            "System.Collections.DictionaryEntry",
        ),
        (
            "$h=[ordered]@{}; $h.Keys.SyncRoot.Add($null); @{}+$h",
            "System.NullReferenceException",
            "Object reference",
        ),
        (
            "$h=[ordered]@{A=2}; $h.Keys.SyncRoot[0].set_Key($null); $h+@{}",
            "System.ArgumentNullException",
            "Parameter 'key'",
        ),
        (
            "$h=[Collections.Specialized.OrderedDictionary]::new(-1); @{}+$h",
            "System.ArgumentOutOfRangeException",
            "'capacity'",
        ),
    ] {
        operation_error(script, id, message);
    }
}

#[test]
fn operand_conversion_reports_the_target_and_actual_value() {
    for (script, id, detail) in [
        (
            "(1,2)*[int]",
            "ConvertToFinalInvalidCastException",
            r#""System.Int32" value of type "System.RuntimeType" to type "System.UInt32""#,
        ),
        (
            "'x'*[datetime]'2025-01-01'",
            "InvalidCastIConvertible",
            "Invalid cast from 'DateTime' to 'Int32'",
        ),
        (
            "(1,2)*[timespan]'00:01'",
            "ConvertToFinalInvalidCastException",
            r#""00:01:00" value of type "System.TimeSpan""#,
        ),
        ("$OFS='|'; 2 -lt (3,4)", "ComparisonFailure", r#"to "3|4""#),
        ("1 + '#-2'", "InvalidCastFromStringToInteger", "minus sign"),
        (
            "1y + '#FFF'",
            "InvalidCastFromStringToInteger",
            "signed byte",
        ),
        (
            "1.5d + (1.0/0.0)",
            "System.OverflowException",
            "for a Decimal",
        ),
        (
            "79228162514264337593543950335d + 1",
            "RuntimeException",
            "for a Decimal",
        ),
        ("(1.0/0.0)..2", "System.OverflowException", "for an Int32"),
        (
            "'\u{a0}2\u{a0}'..2",
            "System.FormatException",
            "correct format",
        ),
        (
            "'2147483648999abc'..2",
            "System.FormatException",
            "correct format",
        ),
    ] {
        operation_error(script, id, detail);
    }
}

#[test]
fn arithmetic_parses_numeric_strings_and_retains_decimal_scale() {
    use Value::Double;
    use Value::Int32;
    assert_eq!(
        scalars("1s+'1,2';1us+'1,2';1uy+'1,2';1y+'1,2';1 + '#0x12';1y+'#FF'; 0+'1e9999'"),
        [
            Int32(13),
            Int32(13),
            Int32(13),
            Int32(13),
            Int32(19),
            Int32(0),
            Double(f64::INFINITY)
        ]
    );
    assert_eq!(
        scalars("1.5d -lt (1.0/0.0); 1e100 -gt 1d; 1d -gt -1e100; 0d -eq @{}; 0d -ne [ordered]@{}"),
        [true, true, true, true, false].map(Value::Boolean)
    );
    let results = scalars(
        "0.00d%1.234d;2.00d%1.000d;0.0000000000000000000000000001d / 2;0.0000000000000000000000000019d / 2;0.00d / 3d",
    );
    let decimals = results
        .iter()
        .map(|value| match value {
            Value::Decimal(n) => n.to_string(),
            other => panic!("{other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        decimals,
        [
            "0.00",
            "0.000",
            "0",
            "0.000000000000000000000000001",
            "0.00"
        ]
    );
}

#[test]
fn big_integer_operators_preserve_precision_and_left_operand_binding() {
    assert_eq!(
        scalars("[char]'A' -eq 65n; (0.0/0.0) -lt 2n; (0.0/0.0) -le 2n"),
        [false, true, true].map(Value::Boolean)
    );
    for (script, detail) in [
        ("[char]'A' -gt 2n", "Object must implement IConvertible"),
        (
            "1 -lt 18446744073709551615n",
            "Arithmetic operation resulted in an overflow",
        ),
        ("1 -lt 18446744073709551616n", "too small for an Int32"),
        ("1u -gt (-2147483648n)", "too small for a UInt32"),
        (
            "1u -gt (-2147483647n)",
            "Arithmetic operation resulted in an overflow",
        ),
    ] {
        operation_error(script, "ComparisonFailure", detail);
    }
    let output = scalars(
        "1 - '10n'; 1 + '10n'; 10n / 3; -17n % 5n; 10n + 0.9d; [bigint]1.9; 100000000000000000000000000000000n * 3",
    );
    let values = output
        .iter()
        .map(|value| match value {
            Value::BigInteger(n) => n.to_string(),
            other => panic!("{other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        values,
        [
            "-9",
            "11",
            "3",
            "-2",
            "10",
            "1",
            "300000000000000000000000000000000"
        ]
    );
    assert_eq!(
        scalars("1 -gt '10n'; 1 -eq '1n'; 10n -eq 10.9; 10.9 -gt 10n; 0n -eq @{}; !0n"),
        [false, true, true, true, true, true].map(Value::Boolean)
    );
    assert_eq!(scalars("1d - '10n'; 1.5d + 10n"), scalars("-9d; 11.5d"));
    assert_eq!(
        scalars(
            "$d=@{}; $d[100000000000000000000000000001n]=3;$d[100000000000000000000000000000n+1]"
        ),
        [Value::Int32(3)]
    );
    assert_eq!(
        scalars("(1+'10n').GetType().Name; (1+'10n').ToString()"),
        [
            Value::String("BigInteger".into()),
            Value::String("11".into())
        ]
    );
    for (script, id, detail) in [
        (
            "79228162514264337593543950335d + 1n",
            "DotNetMethodException",
            "op_Addition",
        ),
        ("1 / 0n", "DotNetMethodException", "op_Division"),
        ("10n % 0", "DotNetMethodException", "op_Modulus"),
        (
            "10n + 'abc'",
            "MethodArgumentConversionInvalidCastArgument",
            "The value could not be parsed",
        ),
        (
            "1 -lt 100000000000000000000000000000000n",
            "ComparisonFailure",
            "an Int32",
        ),
        (
            "10n..11n",
            "System.InvalidCastException",
            "System.IConvertible",
        ),
        (
            "(1,2) * (-1n)",
            "InvalidCastTargetInvocationExceptionop_Explicit",
            "overflow",
        ),
    ] {
        operation_error(script, id, detail);
    }
}

#[test]
fn grouped_exponents_and_invalid_hex_have_distinct_conversion_paths() {
    assert_eq!(
        scalars("'2d' - '1,2.5'; '2n' - '1,2.5'"),
        scalars("-10d; -10n")
    );
    assert_eq!(
        scalars("-1n -gt $null; $null -lt -1n"),
        [Value::Boolean(true), Value::Boolean(true)]
    );
    for (script, id, detail) in [
        (
            "1.5 + 'n,an'",
            "InvalidCastFromStringToDoubleOrSingle",
            "correct format",
        ),
        (
            "1.5 + 'i,nf'",
            "InvalidCastFromStringToDoubleOrSingle",
            "correct format",
        ),
        (
            "1n + '1_2'",
            "MethodArgumentConversionInvalidCastArgument",
            "could not be parsed",
        ),
        (
            "[bigint]'foo'",
            "InvalidCastFromStringToInteger",
            "could not be parsed",
        ),
        (
            "[char]65n",
            "InvalidCastIConvertible",
            "Object must implement IConvertible",
        ),
    ] {
        operation_error(script, id, detail);
    }
    for expr in [
        "'2d' - 'foo'",
        "'2.0' / 'foo'",
        "'2L' % 'foo'",
        "'2n' - 'foo'",
    ] {
        operation_error(expr, "InvalidCastFromStringToInteger", "System.Int32");
    }
    assert_eq!(scalars("1.5 + '1,2e9999'"), [Value::Double(f64::INFINITY)]);
    // Keep the exact decimal as for explicit casts (PowerShell quirks #4).
    assert_eq!(scalars("1d + '1,4.5e-2'"), scalars("1.145d"));
    for (script, detail) in [
        ("1 + '#++2'", "recognizable digits"),
        ("1 + '#0x+2'", "recognizable digits"),
        ("1s + '#ffffffffffffffff'", "a UInt32"),
        ("1 + '&h'", "Index was out of range"),
    ] {
        operation_error(script, "InvalidCastFromStringToInteger", detail);
    }
    operation_error(
        "(1,2) * [ref]2",
        "ConvertToFinalInvalidCastException",
        r#"PSReference`1[System.Int32]" value"#,
    );
}
