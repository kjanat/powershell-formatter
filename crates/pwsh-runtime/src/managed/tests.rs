use super::*;
use hao::dotnet::entries::GenericParam;
use hao::dotnet::signature::MethodSig;

fn parameters(count: u16) -> Vec<Entry<GenericParam>> {
    (0..count)
        .map(|i| Entry::new(GenericParam::new(i, format!("T{i}"))))
        .collect()
}

#[test]
fn host_signatures_limit_type_paths_independently() {
    let mut runtime = Runtime::default();
    for (name, count) in [("Wide`65", 65), ("Box`1", 1)] {
        let ty = TypeDef {
            name: name.into(),
            generic_params: parameters(count),
            ..TypeDef::default()
        };
        runtime.types.insert(key(name), Entry::new(ty));
    }

    let wide = format!("Wide[{}]", ["int[]"; 65].join(","));
    let Sig::GenericInst { args, .. } = runtime.signature(&wide).unwrap() else {
        panic!("missing generic arguments")
    };
    assert_eq!(args.len(), 65);
    for suffixes in [62, 63] {
        let name = format!("Box[int{}]", "[]".repeat(suffixes));
        assert_eq!(runtime.signature(&name).is_ok(), suffixes == 62);
        assert_eq!(runtime.target(&name).is_ok(), suffixes == 62);
    }
    let deep = format!("{}int{}", "Box[".repeat(4096), "]".repeat(4096));
    assert!(matches!(
        runtime.target(&deep),
        Err(ManagedError::UnknownType(_))
    ));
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
        .select_method(&target, "Wide", &[], &args, &[])
        .unwrap();
    assert_eq!(inst.method_args, vec![Sig::INT32; args.len()]);
    for explicit in [&[][..], &[Sig::INT32][..]] {
        assert!(matches!(
            frame.select_method(&target, "MissingRows", explicit, &args[..1], &[]),
            Err(ManagedError::NoOverload(_))
        ));
    }
}
