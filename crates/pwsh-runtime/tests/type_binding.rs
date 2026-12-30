//! Dynamic CLR input must earn the same positional and constraint proofs as static types.
use pwsh_runtime::AssemblyId;
use pwsh_runtime::CallingConvention;
use pwsh_runtime::DefinitionId;
use pwsh_runtime::GenericArgument;
use pwsh_runtime::GenericBinding;
use pwsh_runtime::ParameterType;
use pwsh_runtime::ReturnType;
use pwsh_runtime::SignatureError;
use pwsh_runtime::TypeId;
use pwsh_runtime::TypeModifier;
use pwsh_runtime::TypeRef;
use pwsh_runtime::TypeSignature;
use pwsh_runtime::Value;

fn arg(ty: impl Into<TypeRef>) -> GenericArgument {
    GenericArgument::try_from(ty.into()).unwrap()
}

#[test]
fn validate_positions_before_publishing_a_node() {
    for name in ["System.Void", "System.Collections.Generic.List`1"] {
        assert!(ParameterType::try_from(TypeRef::from(name)).is_err());
    }
    for name in ["System.Void", "System.Int32&", "System.Void*"] {
        assert!(GenericArgument::try_from(TypeRef::from(name)).is_err());
    }
    for name in [
        "No.Such.Type",
        "System.Int32&[]",
        "System.Int32&&",
        "System.Int32&*",
        "System.Void[]",
        "System.Int32[**]",
        "System.Int32[3]",
        "System.Int32[",
        "!+0:System.Collections.Generic.List`1",
        "!00:System.Collections.Generic.List`1",
        "!1:System.Collections.Generic.List`1",
        "!!0:0:System.Int32",
    ] {
        let ty = TypeRef::try_from(Value::Type(name.into())).unwrap();
        assert!(ParameterType::try_from(ty.clone()).is_err(), "{name}");
        assert!(ReturnType::try_from(ty.clone()).is_err(), "{name}");
        assert!(GenericArgument::try_from(ty).is_err(), "{name}");
    }
    assert!(ReturnType::try_from(TypeRef::from(DefinitionId::LIST.type_id())).is_err());
    let result = ReturnType::try_from(TypeRef::from(TypeId::VOID)).unwrap();
    let params = ["System.Void*", "System.Void&", "System.Int32[,]"]
        .map(|s| ParameterType::try_from(TypeRef::from(s)).unwrap());
    let ptr = TypeSignature::function_pointer(result, params.into(), CallingConvention::Managed);
    assert!(GenericArgument::try_from(TypeRef::Signature(ptr.clone())).is_err());
    let array = ptr.with_modifier(TypeModifier::Vector).unwrap();
    assert!(
        TypeSignature::generic(DefinitionId::LIST, vec![arg(TypeRef::Signature(array))]).is_ok()
    );
}

#[test]
fn assembly_and_classification_survive_name_and_value_round_trips() {
    let mut duplicates = vec![];
    for &id in TypeId::ALL {
        let ty = TypeRef::from(id);
        assert_eq!(ty.assembly(), Ok(id.assembly()), "{}", id.name());
        assert_eq!(Ok(ty.clone()), TypeRef::try_from(Value::from(ty.clone())));
        if id.name() == "System.Text.ValueStringBuilder" {
            duplicates.push(ty.clone())
        }
        if TypeId::lookup(id.name()) == Some(id) {
            assert_eq!(ty, TypeRef::from(id.encoded_name()));
        }
    }
    assert_eq!(duplicates.len(), 2);
    assert_ne!(duplicates[0], duplicates[1]);
    for ty in duplicates {
        let ptr = ty.with_modifier(TypeModifier::Pointer).unwrap();
        assert_eq!(ty.assembly(), ptr.assembly());
        assert_eq!(TypeRef::try_from(Value::from(ptr.clone())), Ok(ptr));
    }
}

#[test]
fn dynamic_arity_and_constraints_include_all_slots() {
    let d = DefinitionId::lookup("System.Numerics.IShiftOperators`3").unwrap();
    let i = arg(TypeId::INT32);
    let l = arg("System.Int64");
    assert_eq!(
        GenericBinding::new(d, vec![i.clone()]),
        Err(SignatureError::Arity {
            expected: 3,
            actual: 1
        })
    );
    assert!(GenericBinding::new(d, vec![l.clone(), i, l.clone()]).is_ok());
    assert_eq!(
        GenericBinding::new(d, vec![l; 3]),
        Err(SignatureError::Constraint { index: 0 })
    );
    let vector = DefinitionId::lookup("System.Runtime.Intrinsics.Vector128`1").unwrap();
    let simd = DefinitionId::lookup("System.Runtime.Intrinsics.ISimdVector`2").unwrap();
    let sig = TypeSignature::generic(vector, vec![arg(TypeId::STRING)]).unwrap();
    for child in [arg(sig.full_name()), arg(TypeRef::Signature(sig))] {
        assert!(GenericBinding::new(simd, vec![child.clone(), arg(TypeId::STRING)]).is_ok());
        assert_eq!(
            GenericBinding::new(simd, vec![child, arg(TypeId::INT32)]),
            Err(SignatureError::Constraint { index: 0 })
        );
    }
}

#[test]
fn qualified_input_rejects_spoofed_assemblies_and_invalid_nested_bindings() {
    let list = DefinitionId::LIST.name();
    let core = AssemblyId::CORE.name();
    let wrong = AssemblyId::AUTOMATION.name();
    for invalid in [
        format!("{list}[[System.Int32, {wrong}]]"),
        format!("{list}[[System.Int32, {core}],[System.Int32, {core}]]"),
        format!("{list}[[System.Nullable`1[[System.String, {core}]], {core}]]"),
        format!("{list}[[System.Int32, {core}]]&[]"),
        format!("{list}[[System.Int32, {core}]]junk"),
        format!("{list}[[System.Int32, {core}]]]["),
    ] {
        assert!(
            GenericArgument::try_from(TypeRef::from(invalid.clone())).is_err(),
            "{invalid}"
        );
    }
    let open = format!("{list}[[!0:{list}, {core}]][]");
    let child = arg(open);
    let TypeRef::Signature(sig) = child.as_type() else {
        panic!()
    };
    assert!(sig.open());
    assert_eq!(sig.to_string(), format!("{list}[T][]"));
    let name = format!(
        "{}System.Int32{}",
        format!("{list}[[").repeat(10000),
        format!(", {core}]]").repeat(10000)
    );
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let child = arg(name.clone());
            let TypeRef::Signature(sig) = child.as_type() else {
                panic!()
            };
            assert_eq!(sig.full_name(), name);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn interned_and_static_children_have_the_same_identity_and_hash() {
    use pwsh_runtime::static_types::Int32;
    use pwsh_runtime::static_types::List;
    use pwsh_runtime::static_types::StaticType;
    use pwsh_runtime::static_types::Vector128;
    use std::collections::HashSet;
    let list = List::<Int32>::signature();
    let id = TypeId::lookup(&list.full_name()).unwrap();
    assert_eq!(list.catalog_id(), Some(id));
    let named = TypeRef::from(id);
    let built = List::<Int32>::type_ref();
    for modifier in [
        None,
        Some(TypeModifier::Vector),
        Some(TypeModifier::Pointer),
    ] {
        let wrap = |t: &TypeRef| match modifier {
            None => t.clone(),
            Some(m) => t.with_modifier(m).unwrap(),
        };
        assert!(HashSet::from([wrap(&named)]).contains(&wrap(&built)));
        if modifier == Some(TypeModifier::Pointer) {
            for ty in [wrap(&built), wrap(&named)] {
                assert_eq!(
                    GenericArgument::try_from(ty),
                    Err(SignatureError::InvalidArgument)
                );
            }
            continue;
        }
        let direct = TypeSignature::generic(DefinitionId::LIST, vec![arg(wrap(&named))]).unwrap();
        let other = TypeSignature::generic(DefinitionId::LIST, vec![arg(wrap(&built))]).unwrap();
        assert!(HashSet::from([direct]).contains(&other));
    }
    let simd = DefinitionId::lookup("System.Runtime.Intrinsics.ISimdVector`2").unwrap();
    assert!(
        GenericBinding::new(
            simd,
            vec![arg(Vector128::<List<Int32>>::type_ref()), arg(named)]
        )
        .is_ok()
    );
}
