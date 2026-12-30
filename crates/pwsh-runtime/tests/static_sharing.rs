//! Repeated children in a single static construction share storage just
//! like explicitly cloned handles in the dynamically checked API.
use pwsh_runtime::CallingConvention;
use pwsh_runtime::DefinitionId;
use pwsh_runtime::GenericArgument;
use pwsh_runtime::HeapUsage;
use pwsh_runtime::ParameterType;
use pwsh_runtime::ReturnType;
use pwsh_runtime::TypeModifier;
use pwsh_runtime::TypeRef;
use pwsh_runtime::TypeSignature;
use pwsh_runtime::static_types::FunctionPointer;
use pwsh_runtime::static_types::IAlternateEqualityComparer;
use pwsh_runtime::static_types::Int32;
use pwsh_runtime::static_types::StaticType;
use pwsh_runtime::static_types::Vector;

fn bytes(ty: &TypeRef) -> usize {
    let mut usage = HeapUsage::default();
    ty.account(&mut usage);
    usage.bytes()
}

type Pair<T> = IAlternateEqualityComparer<T, T>;
type Callback<T> = FunctionPointer<T, (T,), 1>;
type Mixed<T> = Pair<Vector<Callback<T>>>;

fn pair(child: TypeRef) -> TypeRef {
    let arg = GenericArgument::try_from(child).unwrap();
    TypeRef::Signature(
        TypeSignature::generic(DefinitionId::IALTERNATE_EQUALITY_COMPARER, vec![arg; 2]).unwrap(),
    )
}

fn callback(child: TypeRef) -> TypeRef {
    TypeRef::Signature(TypeSignature::function_pointer(
        ReturnType::try_from(child.clone()).unwrap(),
        vec![ParameterType::try_from(child).unwrap()],
        CallingConvention::Managed,
    ))
}

fn mixed(child: TypeRef) -> TypeRef {
    pair(callback(child).with_modifier(TypeModifier::Vector).unwrap())
}

// Each level adds a fixed number of nodes and edges. A tree copy would
// multiply storage by two (or four for the mixed case) at every level.
fn check(layers: [TypeRef; 5], build: fn(TypeRef) -> TypeRef) {
    let mut expected = Int32::type_ref();
    let mut previous = bytes(&expected);
    let mut delta = None;
    for layer in layers {
        expected = build(expected);
        assert_eq!(layer, expected);
        let current = bytes(&layer);
        assert_eq!(current, bytes(&expected));
        let growth = current - previous;
        assert!(growth > 0);
        if let Some(first) = delta.replace(growth) {
            assert_eq!(growth, first);
        }
        previous = current;
    }
}

macro_rules! layers {
    ($branch:ident) => {{
        type A = $branch<Int32>;
        type B = $branch<A>;
        type C = $branch<B>;
        type D = $branch<C>;
        type E = $branch<D>;
        [
            A::type_ref(),
            B::type_ref(),
            C::type_ref(),
            D::type_ref(),
            TypeRef::Signature(E::signature()),
        ]
    }};
}

#[test]
fn repeated_generic_arguments_share_storage() {
    check(layers!(Pair), pair);
}
#[test]
fn function_return_and_parameter_share_storage() {
    check(layers!(Callback), callback);
}
#[test]
fn repeated_wrapped_pointers_in_generic_types_share_storage() {
    check(layers!(Mixed), mixed);
}
