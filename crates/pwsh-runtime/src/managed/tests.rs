use super::*;
use hao::dotnet::entries::GenericParam;
use hao::dotnet::signature::MethodSig;

fn parameters(count: u16) -> Vec<Entry<GenericParam>> {
    (0..count)
        .map(|i| Entry::new(GenericParam::new(i, format!("T{i}"))))
        .collect()
}

fn generic_session() -> Session {
    let mut session = Session::default();
    for (name, count) in [("Wide`1025", 1025), ("Box`1", 1), ("Pair`2", 2)] {
        let ty = TypeDef {
            name: name.into(),
            generic_params: parameters(count),
            ..TypeDef::default()
        };
        session.managed.types.insert(key(name), Entry::new(ty));
    }
    session
}

#[test]
fn managed_names_are_stack_safe_on_success_and_failure() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut session = generic_session();
            let depth = 8192;
            let arrays = "[]".repeat(depth);
            let name = format!("{}int{arrays}{}", "Box[".repeat(depth), "]".repeat(depth));
            let closed = format!(
                "{}System.Int32{arrays}{}",
                "Box`1[".repeat(depth),
                "]".repeat(depth)
            );
            let frame = session.frame();
            assert_eq!(
                frame.managed_type_name(&name).as_deref(),
                Some(closed.as_str())
            );
            assert!(frame.managed_full_name(&name).unwrap().ends_with("]]"));
            assert_eq!(frame.try_has_managed_type(&closed), Ok(true));
            for bad in [
                format!("Pair[{name},Unknown]"),
                format!("Box[{name}"),
                format!("{name},int"),
                format!("Pair[{name}]"),
            ] {
                assert_eq!(frame.try_has_managed_type(&bad), Ok(false));
            }
            let rt = &frame.session.managed;
            assert!(rt.specs.borrow().is_empty());
            let mut binding = rt.binding();
            let sig = binding.signature(rt, &name).unwrap();
            assert!(sig.clone() == sig);
            assert!(
                bridge::conversion_name(&binding.signature(rt, &format!("int{arrays}")).unwrap())
                    .unwrap()
                    .ends_with(&arrays)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn managed_binding_budgets_are_independent_and_inclusive() {
    use ManagedBindingResource::*;
    let mut s = generic_session();
    let name = format!("Wide[{}]", ["int[]"; 1025].join(","));
    let limits = ManagedBindingLimits {
        depth: Some(3),
        nodes: Some(2051),
        input_bytes: Some(name.len()),
    };
    s.set_managed_binding_limits(limits);
    assert_eq!(s.managed_binding_limits(), limits);
    assert_eq!(s.frame().try_has_managed_type(&name), Ok(true));
    for (resource, limit, limits) in [
        (
            Depth,
            2,
            ManagedBindingLimits {
                depth: Some(2),
                ..limits
            },
        ),
        (
            Nodes,
            2050,
            ManagedBindingLimits {
                nodes: Some(2050),
                ..limits
            },
        ),
        (
            InputBytes,
            name.len() - 1,
            ManagedBindingLimits {
                input_bytes: Some(name.len() - 1),
                ..limits
            },
        ),
        (
            Depth,
            0,
            ManagedBindingLimits {
                depth: Some(0),
                ..limits
            },
        ),
        (
            Nodes,
            0,
            ManagedBindingLimits {
                nodes: Some(0),
                ..limits
            },
        ),
        (
            InputBytes,
            0,
            ManagedBindingLimits {
                input_bytes: Some(0),
                ..limits
            },
        ),
    ] {
        s.set_managed_binding_limits(limits);
        let frame = s.frame();
        let error = ManagedError::BindingLimit { resource, limit };
        assert_eq!(frame.try_managed_type_name(&name), Err(error.clone()));
        assert_eq!(frame.try_managed_full_name(&name), Err(error.clone()));
        assert_eq!(frame.try_has_managed_type(&name), Err(error));
        assert!(frame.session.managed.specs.borrow().is_empty());
    }
    s.set_managed_binding_limits(ManagedBindingLimits::default());
    assert_eq!(s.frame().try_has_managed_type(&name), Ok(true));
}

#[test]
fn inference_uses_the_methods_generic_parameter_rows() {
    let mut sig = MethodSig::new_static(Sig::VOID, (0..1025).map(Sig::MVar).collect());
    sig.generic_param_count = 1025;
    let mut method = Method::public_static("Wide", sig);
    method.generic_params = parameters(1025);
    let mut malformed = Method::public_static(
        "MissingRows",
        MethodSig::new_static(Sig::VOID, vec![Sig::MVar(0)]),
    );
    malformed.signature.generic_param_count = 1;
    let target = Target {
        ty: Entry::new(TypeDef {
            methods: vec![Entry::new(method), Entry::new(malformed)],
            ..TypeDef::default()
        }),
        types: vec![],
        instance: None,
    };
    let mut session = Session::default();
    let frame = session.frame();
    let args = vec![Value::Int32(1); 1025];
    let (_, inst) = frame
        .select_method(
            &target,
            "Wide",
            &[],
            &args,
            &[],
            &mut frame.session.managed.binding(),
        )
        .unwrap();
    assert_eq!(inst.method_args, vec![Sig::INT32; args.len()]);
    for explicit in [&[][..], &[Sig::INT32][..]] {
        assert!(matches!(
            frame.select_method(
                &target,
                "MissingRows",
                explicit,
                &args[..1],
                &[],
                &mut frame.session.managed.binding()
            ),
            Err(ManagedError::NoOverload(_))
        ));
    }
}

#[test]
fn vm_reflection_follows_constructed_child_tokens() {
    use hao::prelude::well_known::TypeMethod as T;
    use hao::prelude::well_known::WellKnownMethod as W;
    use hao_vm::RuntimeType;
    let s = generic_session();
    let rt = &s.managed;
    let mut binding = rt.binding();
    let mut ty =
        |name: &str| Vm::Type(RuntimeType::of(binding.signature(rt, name).unwrap()).unwrap());
    let arrays = "[]".repeat(4096);
    let name = format!("Box[Box[int{arrays}]]");
    let outer = ty(&name);
    let other = ty(&name.replace("int", "byte"));
    let reflect = |method, stack: &[Vm]| {
        metadata::reflection(W::Type(method), stack, &rt.images)
            .unwrap()
            .1
    };
    let Vm::Str(text) = reflect(T::ToString, std::slice::from_ref(&outer)) else {
        panic!()
    };
    assert_eq!(
        text.to_string().unwrap(),
        format!("Box`1[Box`1[System.Int32{arrays}]]")
    );
    assert!(matches!(
        reflect(T::op_Equality, &[outer.clone(), other]),
        Vm::I32(0)
    ));
    let Vm::Array(args) = reflect(T::GetGenericArguments, &[outer]) else {
        panic!()
    };
    let Vm::Type(inner) = &args.borrow().items[0] else {
        panic!()
    };
    assert!(inner.is_generic());
    let array = ty(&format!("int{arrays}"));
    let Vm::Str(text) = reflect(T::GetName, std::slice::from_ref(&array)) else {
        panic!()
    };
    assert_eq!(text.to_string().unwrap(), format!("Int32{arrays}"));
    let Vm::Type(element) = reflect(T::GetElementType, &[array]) else {
        panic!()
    };
    assert!(element.is_array());
}

#[test]
fn managed_spec_tokens_live_exactly_as_long_as_their_owners() {
    let mut session = generic_session();
    let name = format!("Box[int{}]", "[]".repeat(4096));
    let hold = session
        .managed
        .binding()
        .signature(&session.managed, &name)
        .unwrap();
    session.collect();
    assert!(!session.managed.specs.borrow().is_empty());
    let alias = session
        .managed
        .binding()
        .signature(&session.managed, &name)
        .unwrap();
    assert!(hold == alias);
    drop(hold);
    session.collect();
    assert_eq!(
        metadata::runtime_name(&alias),
        format!("Box`1[System.Int32{}]", "[]".repeat(4096))
    );
    drop(alias);
    session.collect();
    assert!(session.managed.specs.borrow().is_empty());
}
