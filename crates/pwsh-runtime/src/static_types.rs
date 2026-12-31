//! Statically checked CLR types generated from the reflection catalogue.
//!
//! Use a generated name such as [List] to select a definition. The generic
//! arguments, their number, and the calling convention stay in Rust's type
//! system until [StaticType::type_ref] materializes the runtime graph.
//!
//! ```
//! use pwsh_runtime::static_types::{FunctionPointer, Int32, List, StaticType, Unmanaged, Void};
//! type Callback = FunctionPointer<Void, (List<Int32>, Int32), 2, Unmanaged>;
//! let ty = Callback::type_ref();
//! assert_eq!(ty.defining_name(), "System.Void");
//! ```
//!
//! Definition, arity, and argument constraints are checked even when using
//! the underlying [Constructed] directly.
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Constructed, Int32, ListDefinition, StaticType};
//! Constructed::<ListDefinition, (Int32, Int32), 2>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Constructed, Int32, ListDefinition, StaticType};
//! Constructed::<ListDefinition, (Int32, Int32), 1>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Constructed, NullableDefinition, StaticType, String};
//! Constructed::<NullableDefinition, (String,), 1>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Constructed, Int32, StaticType};
//! Constructed::<Int32, (Int32,), 1>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Nullable, StaticType, String};
//! Nullable::<String>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Int32, Nullable, StaticType};
//! Nullable::<Nullable<Int32>>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{IAdditionOperators, Int32, Int64, StaticType};
//! IAdditionOperators::<Int32, Int32, Int64>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{IShiftOperators, Int64, StaticType};
//! IShiftOperators::<Int64, Int64, Int64>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{ISimdVector, Int32, Int64, StaticType, Vector128};
//! ISimdVector::<Vector128<Int32>, Int64>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{CallSite, Int32, StaticType};
//! CallSite::<Int32>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{DefaultConstructor, String};
//! fn needs_constructor<T: DefaultConstructor>() {}
//! needs_constructor::<String>();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Object, SearchValues, StaticType};
//! SearchValues::<Object>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{INumber, StaticType, String};
//! INumber::<String>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Int32, List, Span, StaticType};
//! List::<Span<Int32>>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{List, StaticType, Void};
//! List::<Void>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Int32, List, Pointer, StaticType};
//! List::<Pointer<Int32>>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{ByRef, Int32, List, StaticType};
//! List::<ByRef<Int32>>::type_ref();
//! ```
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{FunctionPointer, List, StaticType, Void};
//! List::<FunctionPointer<Void, (), 0>>::type_ref();
//! ```
//!
//! Marker traits cannot be implemented for a caller's own types.
//!
//! ```compile_fail,E0277
//! use pwsh_runtime::static_types::{Closed, StaticType};
//! struct Fake;
//! impl StaticType for Fake {
//!     type State = Closed;
//!     fn type_ref() -> pwsh_runtime::TypeRef { unreachable!() }
//! }
//! ```
use super::Classification;
use super::GenericArgument;
use super::GenericBinding;
use super::ParameterType;
use super::ReturnType;
use super::Shape;
use crate::ArrayRank;
use crate::CallingConvention;
use crate::DefinitionId;
use crate::TypeId;
use crate::TypeModifier;
use crate::TypeRef;
use crate::TypeSignature;
use sealed::Materializer;
use sealed::Resolved;
use std::marker::PhantomData;

// Keep the tuple witnesses private. In particular a downstream crate must
// never supply its own list of arguments for a known definition.
mod sealed {
    use super::*;
    pub trait Sealed: 'static {}

    /// A single erasure shares every repeated Rust type. The map dies
    /// with the call. Only immutable graph nodes escape to the host.
    #[derive(Default)]
    pub struct Materializer(std::collections::HashMap<std::any::TypeId, Resolved>);

    #[derive(Clone)]
    pub struct Resolved {
        pub(super) ty: TypeRef,
        pub(super) classification: Classification,
    }

    impl Materializer {
        pub(super) fn get<T: StaticType>(&mut self) -> Resolved {
            let key = std::any::TypeId::of::<T>();
            if let Some(known) = self.0.get(&key) {
                return known.clone();
            }
            let resolved = T::build(self);
            self.0.insert(key, resolved.clone());
            resolved
        }
    }

    impl Resolved {
        pub(super) fn named(id: TypeId) -> Self {
            Self {
                ty: id.into(),
                classification: Classification {
                    shape: Shape::Type(id),
                    assembly: id.assembly(),
                },
            }
        }
        pub(super) fn signature(s: TypeSignature, shape: Shape) -> Self {
            Self {
                classification: Classification {
                    shape,
                    assembly: s.assembly(),
                },
                ty: TypeRef::Signature(s),
            }
        }
        pub(super) fn modified(self, m: TypeModifier) -> Self {
            let ty = match self.ty {
                TypeRef::Named(n) => TypeRef::Named(n.modified(m)),
                TypeRef::Signature(s) => TypeRef::Signature(s.append_static(StaticModifier(m))),
            };
            Self {
                ty,
                classification: Classification {
                    shape: Shape::Modified(m),
                    ..self.classification
                },
            }
        }
    }
    pub trait Types<const N: usize>: 'static {
        type State: Openness;
        fn types(cache: &mut Materializer) -> [Resolved; N];
    }
    pub trait Arguments<D, const N: usize>: Types<N> {}
    pub trait Parameters<const N: usize>: Types<N> {}
    pub trait ParameterList: 'static {
        type State: Openness;
        const LEN: usize;
        fn append(cache: &mut Materializer, out: &mut Vec<ParameterType>);
    }
    pub trait Implements<D, A> {}
    pub trait Rank<const N: usize> {
        const RANK: ArrayRank;
    }
}

// A proof created only inside the sealed static modifier implementations.
pub(crate) struct StaticModifier(TypeModifier);
impl StaticModifier {
    pub(crate) fn into_inner(self) -> TypeModifier {
        self.0
    }
}

/// Whether a type contains generic parameters.
pub trait Openness: sealed::Sealed {
    type Union<Other: Openness>: Openness;
    const OPEN: bool;
}

pub enum Open {}
pub enum Closed {}
impl sealed::Sealed for Open {}
impl sealed::Sealed for Closed {}
impl Openness for Open {
    type Union<Other: Openness> = Open;
    const OPEN: bool = true;
}
impl Openness for Closed {
    type Union<Other: Openness> = Other;
    const OPEN: bool = false;
}

/// A type whose validity and openness are known at compile time.
pub trait StaticType: sealed::Sealed {
    type State: Openness;
    #[doc(hidden)]
    fn build(cache: &mut Materializer) -> Resolved;
    fn type_ref() -> TypeRef
    where
        Self: Sized,
    {
        Self::build(&mut Materializer::default()).ty
    }
}

/// A catalogue definition with exactly N generic parameters.
pub trait Definition<const N: usize>: StaticType<State = Open> {
    const ID: DefinitionId;
}

pub trait ReferenceType: StaticType {}
/// A CLR delegate or its base class.
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{DelegateInvocationListEnumerator, String};
/// DelegateInvocationListEnumerator::<String>::signature();
/// ```
pub trait DelegateType: ReferenceType {}
pub trait ValueTypeMarker: StaticType {}
pub trait NonNullableValue: ValueTypeMarker {}
pub trait DefaultConstructor: StaticType {}
pub trait ByRefLike: StaticType {}
pub trait Argument: StaticType {}
/// May be supplied to a parameter without AllowByRefLike.
pub trait OrdinaryArgument: Argument {}
pub trait Return: StaticType {}
pub trait Parameter: Return {}
/// Accepts pointer and by-reference modifiers.
pub trait Modifiable: StaticType {}
pub trait ArrayElement: Modifiable {}

/// A generic application with the definition and its argument count tied
/// together. The catalogue supplies all valid argument tuple implementations.
pub struct Constructed<D: Definition<N>, A: sealed::Arguments<D, N>, const N: usize>(
    PhantomData<(D, A)>,
);

impl<D: Definition<N>, A: sealed::Arguments<D, N>, const N: usize> sealed::Sealed
    for Constructed<D, A, N>
{
}

impl<D: Definition<N>, A: sealed::Arguments<D, N>, const N: usize> Constructed<D, A, N> {
    /// Erase the type-level proof using the same metadata as dynamic binding.
    pub fn signature() -> TypeSignature {
        Self::erase(&mut Materializer::default())
    }
    fn erase(cache: &mut Materializer) -> TypeSignature {
        let arguments = A::types(cache)
            .map(|Resolved { ty, classification }| GenericArgument { ty, classification });
        TypeSignature::from(GenericBinding {
            definition: D::ID,
            arguments: arguments.into(),
        })
    }
}

impl<D: Definition<N>, A: sealed::Arguments<D, N>, const N: usize> StaticType
    for Constructed<D, A, N>
{
    type State = A::State;
    fn build(cache: &mut Materializer) -> Resolved {
        Resolved::signature(Self::erase(cache), Shape::Constructed(D::ID))
    }
}

/// A calling convention chosen at the type level.
pub trait Convention: sealed::Sealed {
    const VALUE: CallingConvention;
}
pub enum Managed {}
pub enum Unmanaged {}
impl sealed::Sealed for Managed {}
impl sealed::Sealed for Unmanaged {}
impl Convention for Managed {
    const VALUE: CallingConvention = CallingConvention::Managed;
}
impl Convention for Unmanaged {
    const VALUE: CallingConvention = CallingConvention::Unmanaged;
}

/// A return type and exactly N parameter types, in declaration order.
/// Use [Function] with [Concat] for more than 16 parameters.
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{FunctionPointer, Int32, StaticType};
/// FunctionPointer::<Int32, (Int32,), 2>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{FunctionPointer, StaticType, Void};
/// FunctionPointer::<Void, (Void,), 1>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{FunctionPointer, ListDefinition, StaticType};
/// FunctionPointer::<ListDefinition, (), 0>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{FunctionPointer, ListDefinition, StaticType, Void};
/// FunctionPointer::<Void, (ListDefinition,), 1>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{FunctionPointer, StaticType, Void};
/// FunctionPointer::<Void, (), 0, bool>::type_ref();
/// ```
pub type FunctionPointer<R, P, const N: usize, C = Managed> = Function<R, Params<P, N>, C>;

/// A tuple of exactly N checked parameters. Join tuples with [Concat].
pub struct Params<P: sealed::Parameters<N>, const N: usize>(PhantomData<P>);

impl<P: sealed::Parameters<N>, const N: usize> sealed::ParameterList for Params<P, N> {
    type State = P::State;
    const LEN: usize = N;
    fn append(cache: &mut Materializer, out: &mut Vec<ParameterType>) {
        out.extend(P::types(cache).map(|r| ParameterType(r.ty)));
    }
}

/// Concatenate checked parameter lists, preserving their declaration order.
pub struct Concat<A: sealed::ParameterList, B: sealed::ParameterList>(PhantomData<(A, B)>);

impl<A: sealed::ParameterList, B: sealed::ParameterList> sealed::ParameterList for Concat<A, B> {
    type State = <A::State as Openness>::Union<B::State>;
    const LEN: usize = A::LEN + B::LEN;
    fn append(cache: &mut Materializer, out: &mut Vec<ParameterType>) {
        A::append(cache, out);
        B::append(cache, out);
    }
}

/// A function pointer with the parameter count inferred from a sealed
/// [Params] or [Concat] list, allowing arbitrary arities.
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{Function, Params, Concat, Int32, StaticType, Void};
/// type Bad = Concat<Params<(Int32,),1>, Params<(Void,),1>>;
/// Function::<Void, Bad>::type_ref();
/// ```
pub struct Function<R: Return, P: sealed::ParameterList, C: Convention = Managed>(
    PhantomData<(R, P, C)>,
);

impl<R: Return, P: sealed::ParameterList, C: Convention> Function<R, P, C> {
    pub const ARITY: usize = P::LEN;
    pub fn signature() -> TypeSignature {
        Self::erase(&mut Materializer::default())
    }
    fn erase(cache: &mut Materializer) -> TypeSignature {
        let r = cache.get::<R>();
        let result = ReturnType(r.ty, r.classification.assembly);
        let mut parameters = Vec::with_capacity(P::LEN);
        P::append(cache, &mut parameters);
        TypeSignature::function_pointer(result, parameters, C::VALUE)
    }
}

impl<R: Return, P: sealed::ParameterList, C: Convention> StaticType for Function<R, P, C> {
    type State = <R::State as Openness>::Union<P::State>;
    fn build(cache: &mut Materializer) -> Resolved {
        Resolved::signature(Self::erase(cache), Shape::Function)
    }
}

macro_rules! function_roles {
    ($($role:path),*) => {
        $(impl<R: Return, P: sealed::ParameterList, C: Convention> $role
            for Function<R, P, C> {})*
    };
}
function_roles!(sealed::Sealed, Return, Parameter, Modifiable, ArrayElement);

macro_rules! wrapper {
    ($name:ident, $bound:ident, $modifier:ident, $($role:ident),*) => {
        pub struct $name<T: $bound>(PhantomData<T>);
        impl<T: $bound> sealed::Sealed for $name<T> {}
        impl<T: $bound> StaticType for $name<T> {
            type State = T::State;
            fn build(cache:&mut Materializer)->Resolved {
                cache.get::<T>().modified(TypeModifier::$modifier)
            }
        }
        $(impl<T: $bound> $role for $name<T> {})*
    };
}
wrapper!(ByRef, Modifiable, ByRef, Return, Parameter);
wrapper!(
    Pointer,
    Modifiable,
    Pointer,
    Return,
    Parameter,
    Modifiable,
    ArrayElement
);
wrapper!(
    Vector,
    ArrayElement,
    Vector,
    Return,
    Parameter,
    Modifiable,
    ArrayElement,
    ReferenceType,
    Argument,
    OrdinaryArgument
);

/// A general CLR array of rank 1 through 32. Use [Vector] for an SZ array.
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{ArrayOf, Int32, StaticType};
/// ArrayOf::<Int32, 0>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{ArrayOf, Int32, StaticType};
/// ArrayOf::<Int32, 33>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{StaticType, Vector, Void};
/// Vector::<Void>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{Int32, Span, StaticType, Vector};
/// Vector::<Span<Int32>>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{ByRef, Int32, Pointer, StaticType};
/// Pointer::<ByRef<Int32>>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{ByRef, Int32, StaticType};
/// ByRef::<ByRef<Int32>>::type_ref();
/// ```
///
/// ```compile_fail,E0277
/// use pwsh_runtime::static_types::{ByRef, Int32, StaticType, Vector};
/// Vector::<ByRef<Int32>>::type_ref();
/// ```
pub struct ArrayOf<T: ArrayElement, const N: usize>(PhantomData<T>)
where
    (): sealed::Rank<N>;

impl<T: ArrayElement, const N: usize> StaticType for ArrayOf<T, N>
where
    (): sealed::Rank<N>,
{
    type State = T::State;
    fn build(cache: &mut Materializer) -> Resolved {
        cache
            .get::<T>()
            .modified(TypeModifier::Array(<() as sealed::Rank<N>>::RANK))
    }
}

macro_rules! array_roles {
    ($($role:path),*) => {
        $(impl<T: ArrayElement, const N: usize> $role for ArrayOf<T, N> where (): sealed::Rank<N> {})*
    };
}
array_roles!(
    sealed::Sealed,
    Return,
    Parameter,
    Modifiable,
    ArrayElement,
    ReferenceType,
    Argument,
    OrdinaryArgument
);

include!(concat!(env!("OUT_DIR"), "/static_types.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constraints_follow_sibling_arguments_and_constructed_types() {
        fn constructible<T: DefaultConstructor>() {}
        fn stack_only<T: ByRefLike>() {}
        constructible::<Int32>();
        constructible::<List<String>>();
        stack_only::<Span<Int32>>();
        IAdditionOperators::<Int32, Int32, Int32>::signature();
        IShiftOperators::<Int64, Int32, Int64>::signature();
        ISimdVector::<Vector128<Int32>, Int32>::signature();
        SearchValues::<ValueTuple2<Byte, String>>::signature();
        INumber::<Int32>::signature();
        CallSite::<String>::signature();
        CallSite::<Vector<Int32>>::signature();
        Nullable::<ListEnumerator<String>>::signature();
        IEnumerable::<Span<Int32>>::signature();
    }

    #[test]
    fn generic_parameters_propagate_through_each_layer() {
        fn open<T: StaticType<State = Open>>() {}
        fn closed<T: StaticType<State = Closed>>() {}
        type Receiver = List<Vector<ListDefinition>>;
        type Callback = FunctionPointer<Pointer<Void>, (Int32, ByRef<Receiver>), 2>;
        open::<Receiver>();
        open::<Callback>();
        open::<SearchValues<Vector128Definition>>();
        closed::<List<Vector<List<Int32>>>>();
        assert!(List::<ListDefinition>::signature().open());
        assert!(Receiver::signature().open());
        assert!(Callback::signature().open());
        assert!(SearchValues::<Vector128Definition>::signature().open());
    }

    #[test]
    fn concatenation_preserves_order_and_infers_arity() {
        type Pair = Params<(Int32, Byte), 2>;
        type Four = Concat<Pair, Pair>;
        type Eight = Concat<Four, Four>;
        type Callback = Function<Void, Concat<Concat<Eight, Eight>, Params<(String,), 1>>>;
        assert_eq!(Callback::ARITY, 17);
        let sig = Callback::signature();
        assert_eq!(sig.parameters().len(), 17);
        assert_eq!(sig.parameter(14), Some(&Int32::type_ref()));
        assert_eq!(sig.parameter(15), Some(&Byte::type_ref()));
        assert_eq!(sig.parameter(16), Some(&String::type_ref()));
    }

    #[test]
    fn wrappers_and_conventions_survive_erasure() {
        type Callback = FunctionPointer<
            ByRef<Void>,
            (Vector<Pointer<Void>>, ArrayOf<Int32, 1>, ArrayOf<Byte, 32>),
            3,
            Unmanaged,
        >;
        let signature = Callback::signature();
        assert_eq!(signature.return_type(), Some(&ByRef::<Void>::type_ref()));
        assert_eq!(signature.parameters().len(), 3);
        assert_eq!(
            signature.parameter(0).unwrap().defining_name(),
            "System.Void*[]"
        );
        assert_eq!(
            signature.parameter(1).unwrap().defining_name(),
            "System.Int32[*]"
        );
        assert_eq!(
            signature.parameter(2).unwrap().defining_name(),
            format!("System.Byte[{}]", ",".repeat(31))
        );
        assert!(signature.unmanaged());
        assert_eq!(signature.assembly(), Void::type_ref().assembly().unwrap());
        assert!(!FunctionPointer::<Callback, (), 0>::signature().unmanaged());
        List::<Vector<Callback>>::signature();
    }
}
