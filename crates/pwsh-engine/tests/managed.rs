use pwsh_engine::invoke_bound;
use pwsh_engine::run;
use pwsh_runtime::ManagedError;
use pwsh_runtime::ManagedLimits;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

const IMAGE: &[u8] = include_bytes!("managed/Fixture.dll");
const LIB: &[u8] = include_bytes!("managed/Arithmetic.dll");

fn session() -> Session {
    let mut s = Session::default();
    assert_eq!(s.load_assembly(IMAGE).unwrap(), "Fixture");
    s
}

fn script(s: &mut Session, source: &str) -> Vec<Value> {
    let mut out = vec![];
    assert_eq!(
        run(s, source, |r| {
            out.push(r.value().clone());
            Continue(())
        })
        .unwrap(),
        Continue(())
    );
    out
}
fn call(s: &mut Session, name: &str, args: &[Value]) -> Result<Option<Value>, ManagedError> {
    s.frame()
        .invoke_managed(&Value::Type("Example.Demo".into()), name, &[], args)
}

#[test]
fn image_entry_point_and_dependency_linking() {
    let mut s = session();
    assert!(matches!(
        s.load_assembly(&IMAGE[..48]),
        Err(ManagedError::Image(_))
    ));
    assert!(matches!(
        s.load_assembly(IMAGE),
        Err(ManagedError::Duplicate(_))
    ));
    assert_eq!(
        s.frame().run_entry_point("Fixture", &["hello", "world"]),
        Ok(Some(Value::Int32(7)))
    );
    let text = String::from_utf16(&s.take_managed_console()).unwrap();
    assert_eq!(
        text,
        if cfg!(windows) {
            "hello2\r\n"
        } else {
            "hello2\n"
        }
    );
    assert!(s.take_managed_console().is_empty());
    assert!(matches!(
        call(&mut s, "External", &[Value::Int32(4)]),
        Err(ManagedError::Unsupported(_))
    ));
    s.load_assembly(LIB).unwrap();
    assert_eq!(
        call(&mut s, "External", &[Value::Int32(4)]),
        Ok(Some(Value::Int32(8)))
    );
    assert!(matches!(
        s.frame().run_entry_point("Arithmetic", &[]),
        Err(ManagedError::NoEntryPoint(_))
    ));
}

#[test]
fn framework_collections_loops_and_interface_dispatch() {
    assert_eq!(
        script(
            &mut session(),
            "[example.demo]::compute(4); [Example.Demo]::Title(' hi ')"
        ),
        [Value::Int32(18), Value::String("HI".into())]
    );
}

#[test]
fn generic_instantiation_and_overload_selection() {
    assert_eq!(
        script(
            &mut session(),
            r#"
        [Example.Demo]::Identity[int](17)
        [Example.Demo]::Identity('abc')
        $b=[Example.Box[int]]::new(12)
        $b.Value
        $b.Echo[string]('yes')
        [Example.Demo]::Pick(42)
        [Example.Demo]::Pick(42L)
        [Example.Demo]::Pick('42')
        [Example.Demo]::Widen([byte]1)
        [Example.Demo]::Widen(1.1)
        [Example.Demo]::Pick([byte]1)
        [Example.Demo]::Pick([double]1)
        [Example.Demo]::Pick($null)
    "#
        ),
        [
            Value::Int32(17),
            Value::String("abc".into()),
            Value::Int32(12),
            Value::String("yes".into()),
            Value::Int32(1),
            Value::Int32(2),
            Value::Int32(3),
            Value::Int32(2),
            Value::Int32(1),
            Value::Int32(1),
            Value::Int32(3),
            Value::Int32(2)
        ]
    );
}

#[test]
fn inherited_virtual_methods_properties_and_bound_lifetime() {
    let mut s = session();
    let mut records = vec![];
    assert_eq!(
        run(
            &mut s,
            r#"
        $c=[Example.Counter]::new(2)
        $c.Twice(5)
        $c.Self().Step=7
        [Example.Counter]::ThroughInterface($c,1)
        $c.Apply
    "#,
            |v| {
                records.push(v);
                Continue(())
            }
        )
        .unwrap(),
        Continue(())
    );
    assert_eq!(records[0].value(), &Value::Int32(9));
    assert_eq!(records[1].value(), &Value::Int32(8));
    assert_eq!(
        invoke_bound(&mut s, &records[2], &[Value::Int32(3)])
            .unwrap()
            .unwrap()
            .value(),
        &Value::Int32(10)
    );
    drop(records);
    s.collect();
    assert_eq!(s.managed_allocations(), 0);
}

#[test]
fn static_initialization_exceptions_void_and_null() {
    let mut s = session();
    assert_eq!(
        script(
            &mut s,
            r#"
        [Example.Demo]::Calls
        [Example.Demo]::Divide(0)
        [Example.Demo]::Divide(3)
        [Example.Demo]::Increment()
        [Example.Demo]::Nothing()
        [Example.Demo]::Calls
    "#
        ),
        [
            Value::Int32(5),
            Value::Int32(-1),
            Value::Int32(4),
            Value::Null,
            Value::Int32(8)
        ]
    );
    assert_eq!(script(&mut s, "[Example.Demo]::Calls"), [Value::Int32(8)]);
    assert_eq!(
        script(&mut session(), "[Example.Demo]::Calls"),
        [Value::Int32(5)]
    );
    let error = call(&mut s, "Throw", &[]).unwrap_err();
    assert!(
        matches!(&error,ManagedError::Exception(s) if s.contains("InvalidOperationException")),
        "{error}"
    );
}

#[test]
fn array_arguments_keep_identity_and_copy_back() {
    let mut s = session();
    assert_eq!(
        script(
            &mut s,
            r#"
        $a=[Example.Demo]::Pair(8)
        $b=[Example.Demo]::Bump($a,$a)
        $a[0]
        $b[0]=25
        $a[0]
        $a[1]
    "#
        ),
        [Value::Int32(10), Value::Int32(25), Value::Int32(9)]
    );
}

#[test]
fn member_enumeration_revisits_empty_aliases_after_a_managed_getter() {
    let mut s = session();
    assert_eq!(
        script(
            &mut s,
            r#"
            $a = @(0)
            $writer = [Example.ArrayWriter]::new($a)
            ($a, $writer, $a).Step
            "#
        ),
        [Value::Int32(2), Value::Int32(1)]
    );
}

#[test]
fn execution_limits_and_cycle_collection() {
    let mut s = session();
    for _ in 0..100 {
        assert_eq!(call(&mut s, "Cycles", &[]), Ok(Some(Value::Int32(3))));
        assert_eq!(s.managed_allocations(), 0)
    }
    s.set_managed_limits(ManagedLimits {
        steps: 100,
        ..ManagedLimits::default()
    });
    assert!(matches!(
        call(&mut s, "Loop", &[]),
        Err(ManagedError::Limit(_))
    ));
}

#[test]
fn constraints_and_unavailable_services_fail_before_returning_success() {
    let mut s = session();
    assert_eq!(
        call(&mut s, "OnlyValue", &[Value::Byte(1)]),
        Ok(Some(Value::Int32(11)))
    );
    assert_eq!(
        call(&mut s, "OnlyClass", &[Value::String("a".into())]),
        Ok(Some(Value::Int32(12)))
    );
    for (name, v) in [
        ("OnlyValue", Value::String("a".into())),
        ("OnlyClass", Value::Byte(1)),
        ("OnlyTransform", Value::Boolean(false)),
    ] {
        assert!(matches!(
            call(&mut s, name, &[v]),
            Err(ManagedError::NoOverload(_))
        ));
    }
    assert_eq!(
        script(
            &mut s,
            "[Example.Demo]::OnlyTransform([Example.Counter]::new(7)); [Example.Demo]::NeedsNew[int]()"
        ),
        [Value::Int32(12), Value::Int32(13)]
    );
    assert!(matches!(
        s.frame().invoke_managed(
            &Value::Type("Example.Demo".into()),
            "NeedsNew",
            &["string"],
            &[]
        ),
        Err(ManagedError::NoOverload(_))
    ));
    assert!(matches!(
        call(&mut s, "Unsupported", &[]),
        Err(ManagedError::Unsupported(_))
    ));
    let deep = format!("int{}", "[]".repeat(30_000));
    assert!(matches!(
        s.frame().invoke_managed(
            &Value::Type("Example.Demo".into()),
            "Identity",
            &[&deep],
            &[]
        ),
        Err(ManagedError::NoOverload(_))
    ));
    assert_eq!(
        s.frame().invoke_managed(
            &Value::Type("Example.Demo".into()),
            "Identity",
            &[&deep],
            &[Value::Null]
        ),
        Ok(Some(Value::Null))
    );
}

#[test]
fn bcl_uses_session_clock_and_host_processor_count() {
    let mut s = session();
    s.set_clock(Some(std::time::UNIX_EPOCH));
    assert_eq!(
        call(&mut s, "Utc", &[]),
        Ok(Some(Value::Int64(621_355_968_000_000_000)))
    );
    assert_eq!(
        call(&mut s, "Processors", &[]),
        Ok(Some(Value::Int32(
            std::thread::available_parallelism().map_or(1, |n| n.get() as i32)
        )))
    );
}

#[test]
fn nested_cycles_and_failed_marshaling_do_not_poison_other_calls() {
    let mut s = session();
    {
        let mut frame = s.frame();
        let target = Value::Type("Example.Demo".into());
        let inner = frame.array(vec![Value::Null]).unwrap();
        frame.replace(inner, 0, Value::Object(inner)).unwrap();
        let outer = frame.array(vec![Value::Object(inner)]).unwrap();
        assert_eq!(
            frame.invoke_managed(&target, "Ignore", &[], &[Value::Object(outer)]),
            Ok(None)
        );
        let dictionary = frame.dictionary(pwsh_runtime::Order::Unordered);
        frame.replace(inner, 0, Value::Object(dictionary)).unwrap();
        assert!(matches!(
            frame.invoke_managed(&target, "Ignore", &[], &[Value::Object(outer)]),
            Err(ManagedError::Unsupported(_))
        ));
        assert_eq!(
            frame.invoke_managed(&target, "Pick", &[], &[Value::Int32(1)]),
            Ok(Some(Value::Int32(1)))
        );
    }
    assert_eq!(s.managed_allocations(), 0);
    assert_eq!(s.live_objects(), 0);
}

#[test]
fn static_array_root_survives_frames_and_exception_updates_are_visible() {
    let mut s = session();
    {
        let mut frame = s.frame();
        let target = Value::Type("Example.Demo".into());
        let a = frame
            .typed_array("Int32", vec![1], vec![Value::Int32(4)])
            .unwrap();
        assert_eq!(
            frame.invoke_managed(&target, "Save", &[], &[Value::Object(a)]),
            Ok(None)
        );
        frame.replace(a, 0, Value::Int32(11)).unwrap();
        assert_eq!(
            frame.invoke_managed(&target, "Read", &[], &[]),
            Ok(Some(Value::Int32(11)))
        );
        assert!(matches!(
            frame.invoke_managed(&target, "Fail", &[], &[Value::Object(a)]),
            Err(ManagedError::Exception(_))
        ));
        let pwsh_runtime::Object::Array(items) = frame.inspect(a).unwrap() else {
            panic!()
        };
        assert_eq!(items[0], Value::Int32(12));
        frame.replace(a, 0, Value::Int32(19)).unwrap();
    }
    assert_eq!(s.managed_allocations(), 1);
    assert_eq!(call(&mut s, "Read", &[]), Ok(Some(Value::Int32(19))));
    assert_eq!(call(&mut s, "Save", &[Value::Null]), Ok(None));
    assert_eq!(s.managed_allocations(), 0);
}

#[test]
fn closures_streams_and_generic_base_constraints_survive_separate_calls() {
    let mut s = session();
    assert_eq!(call(&mut s, "Capture", &[Value::Int32(7)]), Ok(None));
    assert_eq!(call(&mut s, "Resume", &[]), Ok(Some(Value::Int32(8))));
    assert_eq!(call(&mut s, "Resume", &[]), Ok(Some(Value::Int32(9))));
    assert_eq!(call(&mut s, "Stream", &[]), Ok(None));
    assert_eq!(call(&mut s, "NextByte", &[]), Ok(Some(Value::Int32(42))));
    assert_eq!(call(&mut s, "NextByte", &[]), Ok(Some(Value::Int32(43))));
    let mut frame = s.frame();
    let ty = Value::Type("Example.Demo".into());
    assert!(matches!(
        frame.invoke_managed(&ty, "RequiresBase", &["int", "long"], &[]),
        Err(ManagedError::NoOverload(_))
    ));
    assert_eq!(
        frame.invoke_managed(
            &ty,
            "RequiresBase",
            &["Example.Counter", "Example.Transform"],
            &[]
        ),
        Ok(Some(Value::Int32(42)))
    );
}

#[test]
fn constrained_calls_and_bound_method_metadata_match_powershell() {
    let mut s = session();
    assert_eq!(
        script(
            &mut s,
            r#"
        [Example.Demo]::Widen([object]1.1)
        [Example.Demo]::Compute("0x2")
        [Example.Demo]::Identity[char]("💡".Substring(1))
        [Example.Demo]::Bump(@(1),@(1))
        [Example.Demo]::Identity[object[]]([string[]]@("a","b")).GetType().FullName
        [Example.Demo]::Identity[object[]]([int[]]@(1,2)).GetType().FullName
        $c=[Example.Counter]::new(2)
        $apply=$c.Apply
        $apply.Invoke([object[]]@(4))
        $apply.OverloadDefinitions
        $c.GetType().FullName
        $c.ToString()
        $c.Count
        $c.Length
        $c.Equals($c)
    "#
        ),
        [
            Value::Int32(2),
            Value::Int32(7),
            Value::Char(0xdca1),
            Value::Int32(2),
            Value::String("System.String[]".into()),
            Value::String("System.Object[]".into()),
            Value::Int32(6),
            Value::String("int Apply(int input)".into()),
            Value::String("int ITransform.Apply(int input)".into()),
            Value::String("Example.Counter".into()),
            Value::String("Example.Counter".into()),
            Value::Int32(1),
            Value::Int32(1),
            Value::Boolean(true),
        ]
    );
    for expression in [
        "char](65.0)",
        "char]($true)",
        "int]([System.Management.Automation.Language.NullString]::Value)",
    ] {
        let err = run(
            &mut s,
            &format!("[Example.Demo]::Identity[{expression}"),
            |_| Continue(()),
        )
        .unwrap_err();
        assert_eq!(
            err.stream_record().unwrap().0,
            "MethodArgumentConversionInvalidCastArgument"
        );
    }
}

#[test]
fn native_limits_abort_managed_argument_conversion_before_dispatch() {
    let mut s = session();
    s.set_execution_limits(pwsh_runtime::ExecutionLimits {
        string_units: Some(5),
        ..Default::default()
    });
    for source in [
        "[Example.Demo]::Title(123456); 9",
        "[Example.Demo]::Title.Invoke(123456); 9",
        "[Example.Demo]::Identity[string](123456); 9",
        "[Example.Demo]::Identity[string[]](@(123456)); 9",
        "[Example.Box[string]]::new(123456); 9",
        "$box=[Example.Box[string]]::new('a'); $box.Value=123456; 9",
    ] {
        let error = pwsh_engine::execute(&mut s, source, &[], |_, event| {
            panic!("{source} emitted {event:?}")
        })
        .unwrap_err();
        assert!(
            matches!(
                error,
                pwsh_engine::Error::ResourceLimit {
                    resource: pwsh_engine::Resource::StringUnits,
                    limit: 5,
                    span,
                } if span.text(source).contains("123456")
            ),
            "{source}: {error:?}"
        );
    }
    assert_eq!(
        script(&mut s, "[Example.Demo]::Title(12345)"),
        [Value::String("12345".into())]
    );
}

#[test]
fn console_limit_is_checked_before_buffering_a_host_argument() {
    let mut s = session();
    s.set_managed_limits(ManagedLimits {
        heap_bytes: 128,
        ..ManagedLimits::default()
    });
    let huge = "x".repeat(100_000);
    assert_eq!(
        s.frame().run_entry_point("Fixture", &[&huge]),
        Err(ManagedError::Limit("console output".into()))
    );
    assert_eq!(s.take_managed_console().capacity(), 0);
    assert_eq!(
        s.frame().run_entry_point("Fixture", &["ok"]),
        Ok(Some(Value::Int32(3)))
    );
}

#[test]
fn primitive_constraints_use_the_pinned_closed_interfaces() {
    let mut s = session();
    let mut frame = s.frame();
    let target = Value::Type("Example.Demo".into());
    for ty in ["int", "string", "double"] {
        assert_eq!(
            frame.invoke_managed(&target, "Comparable", &[ty], &[]),
            Ok(Some(Value::Int32(41)))
        );
    }
    for ty in ["object", "Example.Counter"] {
        assert!(matches!(
            frame.invoke_managed(&target, "Comparable", &[ty], &[]),
            Err(ManagedError::NoOverload(_))
        ));
    }
}

#[test]
fn declared_names_and_property_setters_use_managed_binding() {
    let mut s = session();
    assert_eq!(
        script(
            &mut s,
            r#"
        [example.counter].FullName
        [EXAMPLE.COUNTER].Name
        $c=[example.counter]::new(2)
        $c.Step='1kb'
        $c.Step
        $c.set_Step('2kb')
        $c.Step
    "#
        ),
        [
            Value::String("Example.Counter".into()),
            Value::String("Counter".into()),
            Value::Int32(1024),
            Value::Int32(2048)
        ]
    );
}

#[test]
fn managed_identifiers_and_object_methods_keep_canonical_metadata() {
    let mut s = session();
    assert_eq!(
        script(
            &mut s,
            r#"
            $c = [example.counter]::new(1)
            $c.méthod()
            $m = $c.méthod
            $m.Invoke()
            $m.Name
            $m.OverloadDefinitions
            $get = $c.gettype
            $get.Name
            $get.OverloadDefinitions
            $get.Invoke().FullName
            $str = $c.ToString
            $str.Invoke()
            $str.OverloadDefinitions
            $equals = $c.Equals
            $equals.Invoke($c)
            $equals.Invoke([Example.Counter]::new(1))
            $equals.OverloadDefinitions
        "#
        ),
        [
            Value::Int32(23),
            Value::Int32(23),
            Value::String("MÉTHOD".into()),
            Value::String("int MÉTHOD()".into()),
            Value::String("int ITransform.MÉTHOD()".into()),
            Value::String("GetType".into()),
            Value::String("type GetType()".into()),
            Value::String("Example.Counter".into()),
            Value::String("Example.Counter".into()),
            Value::String("string ToString()".into()),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::String("bool Equals(System.Object obj)".into()),
        ]
    );
}

#[test]
fn closed_generic_type_names_support_round_trips() {
    let mut s = session();
    let mut f = s.frame();
    let boxed = Value::Type("Example.Box[int]".into());
    let instance = f
        .invoke_managed(&boxed, "new", &[], &[Value::Int32(1)])
        .unwrap()
        .unwrap();
    let name = "Example.Box`1[System.Int32]";
    let Value::Object(h) = instance else { panic!() };
    let pwsh_runtime::Object::Managed(obj) = f.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(obj.type_name(), name);
    assert_eq!(
        f.invoke_managed(&instance, "GetType", &[], &[]),
        Ok(Some(Value::Type(name.into())))
    );
    assert_eq!(
        f.invoke_managed(&instance, "ToString", &[], &[]),
        Ok(Some(Value::String(name.into())))
    );
    assert_eq!(f.managed_type_name(name).as_deref(), Some(name));
    assert_eq!(
        f.managed_full_name(name),
        Some(format!(
            "Example.Box`1[[System.Int32, {}]]",
            pwsh_runtime::conversion::CORE_ASSEMBLY
        ))
    );
    assert_eq!(
        f.managed_type_name("example.box[example.box[string[]]]")
            .as_deref(),
        Some("Example.Box`1[Example.Box`1[System.String[]]]")
    );
}

#[test]
fn array_exports_preserve_runtime_types_and_rollback_incomplete_cycles() {
    let mut s = session();
    let target = Value::Type("Example.Demo".into());
    {
        let mut f = s.frame();
        let Some(Value::Object(h)) = f.invoke_managed(&target, "Covariant", &[], &[]).unwrap()
        else {
            panic!()
        };
        let pwsh_runtime::Object::Array(a) = f.inspect(h).unwrap() else {
            panic!()
        };
        assert_eq!(a.element_type(), "String");
        assert_eq!(a[0], Value::String("a".into()));
        assert_eq!(
            f.replace(h, 0, Value::Int32(3)),
            Err(pwsh_runtime::Error::InvalidElementType)
        );
    }
    assert!(matches!(
        call(&mut s, "BadExport", &[]),
        Err(ManagedError::Unsupported(_))
    ));
    assert_eq!(s.live_objects(), 0);
    assert_eq!(
        call(&mut s, "ListIntact", &[]),
        Ok(Some(Value::Boolean(true)))
    );
    let mut f = s.frame();
    let Some(Value::Object(h)) = f.invoke_managed(&target, "Recover", &[], &[]).unwrap() else {
        panic!()
    };
    let pwsh_runtime::Object::Array(a) = f.inspect(h).unwrap() else {
        panic!()
    };
    assert_eq!(
        &a[..],
        &[
            Value::Int32(7),
            Value::String("ok".into()),
            Value::Object(h)
        ]
    );
}

#[test]
fn live_enumerators_keep_collections_and_arrays_across_safepoints() {
    let mut s = session();
    assert_eq!(call(&mut s, "SaveEnumerators", &[]), Ok(None));
    for (list, array) in [(42, 17), (43, 18), (-1, -1)] {
        s.collect();
        assert_eq!(call(&mut s, "NextList", &[]), Ok(Some(Value::Int32(list))));
        s.collect();
        assert_eq!(
            call(&mut s, "NextArray", &[]),
            Ok(Some(Value::Int32(array)))
        );
    }
    assert_eq!(call(&mut s, "ClearEnumerators", &[]), Ok(None));
    assert_eq!(s.managed_allocations(), 0);
}

#[test]
fn managed_bindings_survive_deep_vm_handoff_and_collection() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut s = session();
            let depth = 4096;
            let name = format!(
                "{}int{}{}",
                "Example.Box[".repeat(depth),
                "[]".repeat(depth),
                "]".repeat(depth)
            );
            let closed = format!(
                "{}System.Int32{}{}",
                "Example.Box`1[".repeat(depth),
                "[]".repeat(depth),
                "]".repeat(depth)
            );
            let mut f = s.frame();
            let instance = f
                .invoke_managed(
                    &Value::Type(name.clone().into()),
                    "new",
                    &[],
                    &[Value::Null],
                )
                .unwrap()
                .unwrap();
            f.collect(std::slice::from_ref(&instance)).unwrap();
            assert_eq!(f.managed_member(instance.clone(), "Value"), Ok(Value::Null));
            assert_eq!(
                f.invoke_managed(&instance, "ToString", &[], &[]),
                Ok(Some(Value::String(closed.into())))
            );
            for (target, method) in [
                (&instance, "Echo"),
                (&Value::Type("Example.Demo".into()), "Identity"),
            ] {
                assert_eq!(
                    f.invoke_managed(target, method, &[&name], std::slice::from_ref(&instance)),
                    Ok(Some(instance.clone()))
                );
            }
            let probe = Value::Type("Example.BindingProbe".into());
            assert_eq!(
                f.invoke_managed(&probe, "Cast", &[&name], std::slice::from_ref(&instance)),
                Ok(Some(Value::Boolean(true)))
            );
            let other = name.replace("int", "byte");
            assert_eq!(
                f.invoke_managed(&probe, "Is", &[&other], std::slice::from_ref(&instance)),
                Ok(Some(Value::Boolean(false)))
            );
            assert_eq!(
                f.invoke_managed(&probe, "Equal", &[&name, &other], &[]),
                Ok(Some(Value::Boolean(false)))
            );
            let getter = f.managed_member(instance.clone(), "get_Value").unwrap();
            let Value::Object(h) = f.managed_member(getter, "OverloadDefinitions").unwrap() else {
                panic!()
            };
            let pwsh_runtime::Object::StringCollection(items) = f.inspect(h).unwrap() else {
                panic!()
            };
            let pwsh_runtime::ClrString::Text(definition) = &items[0] else {
                panic!()
            };
            assert_eq!(definition.matches("Example.Box[").count(), depth - 1);
            f.collect(&[]).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn managed_binding_budgets_are_shared_across_calls_type_inputs_and_fatal_to_scripts() {
    use pwsh_runtime::ManagedBindingLimits;
    use pwsh_runtime::ManagedBindingResource;
    let mut s = session();
    s.set_managed_binding_limits(ManagedBindingLimits {
        nodes: Some(1),
        ..Default::default()
    });
    let target = Value::Type("Example.Demo".into());
    let limited = Err(ManagedError::BindingLimit {
        resource: ManagedBindingResource::Nodes,
        limit: 1,
    });
    {
        let mut f = s.frame();
        assert_eq!(
            f.invoke_managed(&target, "Identity", &["int"], &[Value::Int32(1)]),
            limited
        );
        assert_eq!(
            f.invoke_managed_with(
                &target,
                "Pick",
                &[],
                &[Value::Int32(1)],
                &[Some("int")],
                &|_, v, _| Some(v.clone())
            ),
            limited
        );
    }
    for source in [
        "[Example.Box[int]]; 9",
        "[Example.Box[int]]::new(1); 9",
        "[Example.Demo]::Identity[int](1); 9",
    ] {
        let error = pwsh_engine::execute(&mut s, source, &[], |_, event| {
            panic!("{source} emitted {event:?}")
        })
        .unwrap_err();
        assert!(
            matches!(
                error,
                pwsh_engine::Error::ResourceLimit {
                    resource: pwsh_engine::Resource::ManagedBinding(ManagedBindingResource::Nodes),
                    limit: 1,
                    ..
                }
            ),
            "{source}: {error:?}"
        );
    }
    s.set_managed_binding_limits(ManagedBindingLimits {
        input_bytes: Some("Example.Box[int]".len()),
        ..Default::default()
    });
    assert_eq!(
        script(&mut s, "[Example.Box[int]]::new(1).Value"),
        [Value::Int32(1)]
    );
    s.set_managed_binding_limits(ManagedBindingLimits::default());
    assert_eq!(
        script(&mut s, "[Example.Demo]::Identity[int](1)"),
        [Value::Int32(1)]
    );
}

#[test]
fn managed_generic_statics_share_identity_with_compiled_operands() {
    let mut s = session();
    let mut f = s.frame();
    let probe = Value::Type("Example.BindingProbe".into());
    for (i, (argument, reader)) in [
        ("Example.Slot[Example.Slot[int]]", "ReadNested"),
        ("int[][]", "ReadArrays"),
    ]
    .into_iter()
    .enumerate()
    {
        let target = Value::Type(format!("Example.Slot[{argument}]").into());
        let value = Value::Int32(737 + i as i32);
        assert_eq!(
            f.invoke_managed(&target, "Set", &[], std::slice::from_ref(&value)),
            Ok(None)
        );
        f.collect(&[]).unwrap();
        assert_eq!(
            f.invoke_managed(&probe, reader, &[], &[]),
            Ok(Some(value.clone()))
        );
        assert_eq!(
            f.invoke_managed(&probe, "Read", &[argument], &[]),
            Ok(Some(value))
        );
        assert_eq!(
            f.invoke_managed(&probe, "Runs", &[], &[]),
            Ok(Some(Value::Int32(1 + i as i32)))
        );
    }
}

#[test]
fn managed_vm_reflection_and_casts_preserve_constructed_arguments() {
    let mut s = session();
    let mut f = s.frame();
    let probe = Value::Type("Example.BindingProbe".into());
    for name in ["Example.Slot[int[]]", "Example.Slot[Example.Slot[int]]"] {
        let instance = f
            .invoke_managed(&Value::Type(name.into()), "new", &[], &[])
            .unwrap()
            .unwrap();
        for (t, expected) in [(name, true), (&*name.replace("int", "byte"), false)] {
            for method in ["Instance", "Is", "Cast", "CastRef"] {
                let result =
                    f.invoke_managed(&probe, method, &[t], std::slice::from_ref(&instance));
                if !expected && method.starts_with("Cast") {
                    assert_eq!(
                        result,
                        Err(ManagedError::Exception(
                            "System.InvalidCastException".into()
                        ))
                    );
                } else {
                    assert_eq!(
                        result,
                        Ok(Some(Value::Boolean(expected))),
                        "{method} {name} {t}"
                    );
                }
            }
            for method in ["Equal", "Assign"] {
                assert_eq!(
                    f.invoke_managed(&probe, method, &[name, t], &[]),
                    Ok(Some(Value::Boolean(expected)))
                );
            }
        }
        let full = f.managed_full_name(name).unwrap();
        assert_eq!(
            f.invoke_managed(&probe, "Full", &[name], &[]),
            Ok(Some(Value::String(full.into())))
        );
    }
    let full = f.managed_full_name("Example.Slot[int]").unwrap();
    assert_eq!(
        f.invoke_managed(
            &probe,
            "ArgumentFull",
            &["Example.Slot[Example.Slot[int]]"],
            &[]
        ),
        Ok(Some(Value::String(full.into())))
    );
    assert_eq!(
        f.invoke_managed(&probe, "ElementText", &["int[][]"], &[]),
        Ok(Some(Value::String("System.Int32[]".into())))
    );
    for (target, source, expected) in [
        ("int[][]", "uint[][]", true),
        ("int[][]", "byte[][]", false),
        ("object[]", "int[][]", true),
        ("object[][]", "int[][]", false),
        ("Example.ISource[object]", "Example.Port[int[]]", true),
        ("Example.ISource[object]", "Example.Port[int]", false),
        ("Example.ISink[int[]]", "Example.Port[object]", true),
        ("Example.ISink[object]", "Example.Port[int[]]", false),
    ] {
        assert_eq!(
            f.invoke_managed(&probe, "Assign", &[target, source], &[]),
            Ok(Some(Value::Boolean(expected))),
            "{target} from {source}"
        );
    }
    for target in ["byte[][]", "Example.Slot[int][]"] {
        assert_eq!(
            f.invoke_managed(&probe, "ArrayCast", &[target, "int[]"], &[]),
            Err(ManagedError::Exception(
                "System.InvalidCastException".into()
            ))
        );
    }
    for (target, element) in [
        ("int[][]", "int[]"),
        ("int[][]", "uint[]"),
        ("Example.Slot[int][]", "Example.Slot[int]"),
    ] {
        for method in ["ArrayInstance", "ArrayIs", "ArrayCast"] {
            assert_eq!(
                f.invoke_managed(&probe, method, &[target, element], &[]),
                Ok(Some(Value::Boolean(true))),
                "{method} {target} {element}"
            );
        }
    }
}
