use pwsh_runtime::AssemblyId;
use pwsh_runtime::DefinitionId;
use pwsh_runtime::TypeFlags;
use pwsh_runtime::TypeId;
use pwsh_runtime::enums::GenericParameterAttributes as Param;

#[test]
fn every_catalogue_entry_roundtrips_with_its_assembly_and_definition() {
    for (i, &assembly) in AssemblyId::ALL.iter().enumerate() {
        assert_eq!(assembly.index(), i);
        assert_eq!(AssemblyId::lookup(assembly.name()), Some(assembly));
        assert!(!assembly.module().is_empty());
    }
    for (i, &id) in TypeId::ALL.iter().enumerate() {
        assert_eq!(id.index(), i);
        for name in [id.name(), id.encoded_name()] {
            assert_eq!(TypeId::lookup_in(name, id.assembly()), Some(id), "{name}");
            assert_eq!(TypeId::lookup(name).unwrap().name(), id.name());
            assert_eq!(
                TypeId::find(&name.to_ascii_uppercase()).unwrap().name(),
                id.name()
            );
        }
        assert_eq!(id.arity(), id.arguments().len(), "{}", id.name());
        assert_eq!(id.as_definition().is_some(), id.is_generic_definition());
        if let Some(def) = id.definition() {
            assert_eq!(def.assembly(), id.assembly());
            assert_eq!(def.arity(), id.arity());
            assert!(id.flags().contains(TypeFlags::IS_GENERIC_TYPE));
        }
    }
    for (i, &def) in DefinitionId::ALL.iter().enumerate() {
        assert_eq!(def.index(), i);
        assert_eq!(DefinitionId::lookup(def.name()), Some(def));
        assert_eq!(def.type_id().definition(), Some(def));
        assert!(def.arity() > 0);
        assert!(
            def.parameters()
                .iter()
                .map(|p| p.name)
                .eq(def.type_id().arguments().iter().copied())
        );
    }
}

#[test]
fn qualified_lookup_distinguishes_private_types_sharing_a_clr_name() {
    let name = "System.Text.ValueStringBuilder";
    let uri = TypeId::lookup("System.Uri").unwrap().assembly();
    let core = TypeId::lookup_in(name, AssemblyId::CORE).unwrap();
    let other = TypeId::lookup_in(name, uri).unwrap();
    assert_ne!(core, other);
    assert_eq!(core.name(), other.name());
    assert_eq!(other.assembly(), uri);
    assert_eq!(TypeId::lookup(name), Some(core));
    assert_eq!(TypeId::lookup_in(name, AssemblyId::AUTOMATION), None);
    assert_eq!(AssemblyId::lookup("Unknown"), None);
}

#[test]
fn definition_and_classification_cover_nested_and_member_only_types() {
    let list = TypeId::lookup("System.Collections.Generic.List`1[[System.Int32@C]]").unwrap();
    assert_eq!(list.definition(), Some(DefinitionId::LIST));
    assert_eq!(list.as_definition(), None);
    assert_eq!(DefinitionId::lookup(list.name()), None);
    assert!(list.has_default_constructor());
    assert_eq!(TypeId::lookup("System.String"), Some(TypeId::STRING));
    assert!(!TypeId::STRING.has_default_constructor());
    assert!(TypeId::OBJECT.has_default_constructor());
    assert!(TypeId::VOID.is_void());
    assert_eq!(TypeId::find("iNt32"), Some(TypeId::INT32));
    assert_eq!(TypeId::lookup("iNt32"), None);
    let span = DefinitionId::lookup("System.ReadOnlySpan`1").unwrap();
    assert!(span.is_by_ref_like() && span.is_value_type());
    let nested = DefinitionId::lookup("System.Collections.Generic.List`1+Enumerator").unwrap();
    assert_eq!(nested.arity(), 1);
    assert!(nested.is_value_type());
    assert!(
        nested
            .type_id()
            .interfaces()
            .contains(&"System.Collections.Generic.IEnumerator`1[T]")
    );
    let alternate = DefinitionId::IALTERNATE_EQUALITY_COMPARER;
    assert!(alternate.type_id().is_interface());
    assert!(
        alternate.parameters()[0]
            .flags
            .contains(Param::ALLOW_BY_REF_LIKE)
    );
    assert!(
        alternate.parameters()[1]
            .flags
            .contains(Param::ALLOW_BY_REF_LIKE)
    );
    assert!(
        !DefinitionId::LIST.parameters()[0]
            .flags
            .contains(Param::ALLOW_BY_REF_LIKE)
    );
    let nullable = DefinitionId::NULLABLE.parameters()[0];
    assert!(nullable.flags.contains(Param::NON_NULLABLE_VALUE));
    assert!(nullable.flags.contains(Param::DEFAULT_CONSTRUCTOR));
    assert_eq!(nullable.constraints, &["System.ValueType"]);
}

#[test]
fn every_closed_application_roundtrips_with_its_legal_modifiers() {
    use pwsh_runtime::GenericArgument;
    use pwsh_runtime::TypeModifier;
    use pwsh_runtime::TypeRef;
    use pwsh_runtime::TypeSignature;
    use std::collections::HashSet;
    for &id in TypeId::ALL {
        let Some(d) = id.definition().filter(|_| !id.is_generic_definition()) else {
            continue;
        };
        let args = id
            .arguments()
            .iter()
            .map(|name| {
                GenericArgument::try_from(TypeRef::from(TypeId::lookup(name).unwrap())).unwrap()
            })
            .collect();
        let sig = TypeSignature::generic(d, args).unwrap();
        assert_eq!(sig.catalog_id(), Some(id));
        let built = TypeRef::Signature(sig);
        let named = TypeRef::from(id);
        assert!(HashSet::from([built.clone()]).contains(&named));
        for modifier in [
            TypeModifier::Pointer,
            TypeModifier::Vector,
            TypeModifier::ByRef,
        ] {
            let left = built.with_modifier(modifier);
            let right = named.with_modifier(modifier);
            assert_eq!(left, right, "{}", id.name());
            if let (Ok(a), Ok(b)) = (left, right) {
                assert!(HashSet::from([a]).contains(&b));
            }
        }
    }
}

#[test]
fn delegate_bounds_accept_delegate_bases_and_constructions_only() {
    use pwsh_runtime::GenericArgument;
    use pwsh_runtime::GenericBinding;
    use pwsh_runtime::SignatureError;
    use pwsh_runtime::static_types::Action;
    use pwsh_runtime::static_types::ActionDefinition;
    use pwsh_runtime::static_types::Delegate;
    use pwsh_runtime::static_types::DelegateInvocationListEnumerator;
    use pwsh_runtime::static_types::Int32;
    use pwsh_runtime::static_types::MulticastDelegate;
    use pwsh_runtime::static_types::StaticType;
    use pwsh_runtime::static_types::String;
    let d = DefinitionId::lookup("System.Delegate+InvocationListEnumerator`1").unwrap();
    for ty in [
        Delegate::type_ref(),
        MulticastDelegate::type_ref(),
        Action::<Int32>::type_ref(),
        ActionDefinition::type_ref(),
    ] {
        assert!(GenericBinding::new(d, vec![GenericArgument::try_from(ty).unwrap()]).is_ok());
    }
    let sig = DelegateInvocationListEnumerator::<Action<Int32>>::signature();
    assert_eq!(sig.parameter(0), Some(&Action::<Int32>::type_ref()));
    for ty in [String::type_ref(), Int32::type_ref()] {
        assert_eq!(
            GenericBinding::new(d, vec![GenericArgument::try_from(ty).unwrap()]),
            Err(SignatureError::Constraint { index: 0 })
        );
    }
}
