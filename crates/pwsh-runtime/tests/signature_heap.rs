//! Signatures share immutable storage across type graphs, metadata and host roots.
use pwsh_runtime::ArrayRank;
use pwsh_runtime::CallingConvention;
use pwsh_runtime::DefinitionId;
use pwsh_runtime::GenericArgument;
use pwsh_runtime::HeapUsage;
use pwsh_runtime::Metadata;
use pwsh_runtime::NamedType;
use pwsh_runtime::ParameterType;
use pwsh_runtime::Session;
use pwsh_runtime::TypeModifier;
use pwsh_runtime::TypeRef;
use pwsh_runtime::TypeSignature;
use pwsh_runtime::Value;
use std::rc::Rc;

fn bytes(value: &Value) -> usize {
    let mut usage = HeapUsage::default();
    usage.value(value);
    usage.bytes()
}

#[test]
fn parameter_buffers_charge_spare_capacity_at_their_actual_element_size() {
    fn check<T: Clone>(item: T, build: impl Fn(Vec<T>) -> TypeSignature) {
        let compact = vec![item];
        let mut padded = compact.clone();
        padded.reserve_exact(7);
        let extra = padded.capacity() - compact.capacity();
        let compact = Value::TypeSignature(build(compact));
        let padded = Value::TypeSignature(build(padded));
        assert_eq!(compact, padded);
        assert_eq!(bytes(&padded), bytes(&compact) + extra * size_of::<T>());
    }
    let ty = TypeRef::Named("System.Int32".into());
    check(ParameterType::try_from(ty.clone()).unwrap(), |params| {
        TypeSignature::function_pointer(
            ty.clone().try_into().unwrap(),
            params,
            CallingConvention::Managed,
        )
    });
    check(GenericArgument::try_from(ty).unwrap(), |args| {
        TypeSignature::generic(DefinitionId::LIST, args).unwrap()
    });
}

#[test]
fn open_parameters_share_identity_display_and_parameter_storage() {
    let identity: Rc<str> = "!0:System.Collections.Generic.List`1".into();

    let parameter = || TypeRef::Named(NamedType::from(identity.clone()));
    let result = parameter();
    let pointer = |arg| {
        Value::TypeSignature(TypeSignature::function_pointer(
            result.clone().try_into().unwrap(),
            vec![ParameterType::try_from(arg).unwrap()],
            CallingConvention::Managed,
        ))
    };
    let shared = pointer(result.clone());
    let independent = pointer(parameter());
    assert_eq!(shared, independent);
    // A second parameter descriptor still shares its identity.
    assert!(bytes(&independent) > bytes(&shared));
    let mut usage = HeapUsage::default();
    usage.value(&shared);
    let initial = usage.bytes();
    usage.value(&Value::Type(identity.clone()));

    assert_eq!(usage.bytes(), initial);
}

#[test]
fn retained_metadata_and_wrapped_types_share_the_same_graph() {
    let definition: Rc<str> = DefinitionId::IALTERNATE_EQUALITY_COMPARER.name().into();
    let mut owner = TypeSignature::function_pointer(
        TypeRef::from("System.Int32").try_into().unwrap(),
        Vec::new(),
        CallingConvention::Managed,
    )
    .with_modifier(TypeModifier::Vector)
    .unwrap();
    let mut previous = bytes(&Value::TypeSignature(owner.clone()));
    let mut layer = None;
    for _ in 0..12 {
        let child = GenericArgument::try_from(TypeRef::Signature(owner)).unwrap();
        owner = TypeSignature::generic(DefinitionId::IALTERNATE_EQUALITY_COMPARER, vec![child; 2])
            .unwrap();
        let current = bytes(&Value::TypeSignature(owner.clone()));
        // Every layer adds one node and two edges to the same previous node.
        let growth = current - previous;
        if let Some(expected) = layer.replace(growth) {
            assert_eq!(growth, expected);
        }
        previous = current;
    }
    let base = Value::TypeSignature(owner.clone());
    let wrapped = owner.with_modifier(TypeModifier::Vector).unwrap();
    let array = Value::TypeSignature(wrapped.clone());
    let matrix = Value::TypeSignature(
        owner
            .with_modifier(TypeModifier::Array(ArrayRank::new(3).unwrap()))
            .unwrap(),
    );
    assert!(bytes(&array) > bytes(&base));
    assert_eq!(bytes(&matrix), bytes(&array) + 2);

    let mapping = Value::Metadata(Rc::new(Metadata {
        type_name: "System.Reflection.InterfaceMapping".into(),
        text: "mapping".into(),
        owner: Some(definition),
        closed_owner: Some(wrapped),
        name: None,
        token: 0,
    }));
    let mut session = Session::default();
    let metadata = session.frame().retain(mapping.clone()).unwrap();
    let total = session.heap_bytes();
    assert_eq!(total, bytes(&mapping));
    let retained_array = session.frame().retain(array.clone()).unwrap();
    let retained_base = session.frame().retain(base.clone()).unwrap();
    assert_eq!(session.heap_bytes(), total);
    drop(metadata);
    assert_eq!(session.heap_bytes(), bytes(&array));
    drop(retained_array);
    assert_eq!(session.heap_bytes(), bytes(&base));
    drop(retained_base);
    assert_eq!(session.heap_bytes(), 0);
}
