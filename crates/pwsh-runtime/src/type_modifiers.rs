//! CLR element-type modifiers, ordered from the innermost to the outermost.
use crate::HeapUsage;
use std::fmt;
use std::fmt::Write as _;
use std::hash::DefaultHasher;
use std::hash::Hash;
use std::hash::Hasher;
use std::num::NonZeroU8;
use std::rc::Rc;

/// CLR array ranks are in the inclusive range 1..=32.
///
/// ```compile_fail,E0423
/// use pwsh_runtime::ArrayRank;
/// use std::num::NonZeroU8;
/// let invalid = ArrayRank(NonZeroU8::new(33).unwrap());
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ArrayRank(NonZeroU8);

impl ArrayRank {
    pub const fn new(rank: usize) -> Option<Self> {
        if rank > 32 {
            return None;
        }
        match NonZeroU8::new(rank as u8) {
            Some(n) => Some(Self(n)),
            None => None,
        }
    }

    pub const fn get(self) -> usize {
        self.0.get() as usize
    }
}

/// A zero-based single-dimensional vector (`[]`) is distinct from a
/// general array of rank one (`[*]`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TypeModifier {
    Vector,
    Array(ArrayRank),
    Pointer,
    ByRef,
}

impl TypeModifier {
    pub fn array_rank(self) -> Option<ArrayRank> {
        match self {
            Self::Vector => ArrayRank::new(1),
            Self::Array(rank) => Some(rank),
            _ => None,
        }
    }

    /// Split one outer modifier from a textual CLR name. The prefix is
    /// opaque here. Use `str::parse::<TypeModifiers>` to validate a whole chain.
    pub fn split_last(name: &str) -> Option<(&str, Self)> {
        if let Some(base) = name.strip_suffix('&') {
            return Some((base, Self::ByRef));
        }
        if let Some(base) = name.strip_suffix('*') {
            return Some((base, Self::Pointer));
        }
        let (base, dimensions) = name.strip_suffix(']')?.rsplit_once('[')?;
        let modifier = match dimensions {
            "" => Self::Vector,
            "*" => Self::Array(ArrayRank::new(1)?),
            commas if commas.bytes().all(|b| b == b',') => {
                Self::Array(ArrayRank::new(commas.len() + 1)?)
            }
            _ => return None,
        };
        Some((base, modifier))
    }
}

impl fmt::Display for TypeModifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vector => f.write_str("[]"),
            Self::Array(rank) if rank.get() == 1 => f.write_str("[*]"),
            Self::Array(rank) => {
                f.write_char('[')?;
                for _ in 1..rank.get() {
                    f.write_char(',')?;
                }
                f.write_char(']')
            }
            Self::Pointer => f.write_char('*'),
            Self::ByRef => f.write_char('&'),
        }
    }
}

/// A valid modifier chain. Its flat storage keeps parsing, hashing, equality
/// and destruction independent of the native stack depth.
///
/// ```compile_fail,E0308
/// use pwsh_runtime::TypeSignature;
/// fn invalid(base: &TypeSignature) {
///     base.with_modifiers("[]&*");
/// }
/// ```
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct TypeModifiers(Option<Rc<Chain>>);

#[derive(PartialEq, Eq, Debug)]
struct Chain {
    hash: u64,
    items: Box<[TypeModifier]>,
    // Only rendered from typed items. ASCII byte length equals UTF-16 units.
    text: Box<str>,
}

impl Hash for TypeModifiers {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_ref().map(|chain| chain.hash).hash(state);
    }
}

impl TypeModifiers {
    pub fn builder() -> ModifierBuilder {
        ModifierBuilder(Vec::new())
    }

    pub fn as_slice(&self) -> &[TypeModifier] {
        self.0.as_ref().map_or(&[], |chain| &chain.items)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_ref().map_or("", |chain| &chain.text)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub fn last(&self) -> Option<TypeModifier> {
        self.as_slice().last().copied()
    }

    pub fn is_vector(&self) -> bool {
        self.last() == Some(TypeModifier::Vector)
    }

    pub fn array_rank(&self) -> Option<ArrayRank> {
        self.last()?.array_rank()
    }

    pub fn concat(&self, other: &Self) -> Option<Self> {
        if self.is_empty() {
            return Some(other.clone());
        }
        if other.is_empty() {
            return Some(self.clone());
        }
        self.extend(other.as_slice())
    }

    pub(crate) fn append_static(&self, modifier: crate::static_types::StaticModifier) -> Self {
        let mut items = self.as_slice().to_vec();
        items.push(modifier.into_inner());
        ModifierBuilder(items).finish()
    }

    pub(crate) fn extend(&self, more: &[TypeModifier]) -> Option<Self> {
        if self.last() == Some(TypeModifier::ByRef) {
            return None;
        }
        let mut items = Vec::with_capacity(self.as_slice().len() + more.len());
        items.extend_from_slice(self.as_slice());
        items.extend_from_slice(more);
        Self::try_from(items).ok()
    }

    pub(crate) fn peeled(&self) -> Option<Self> {
        let (_, prefix) = self.as_slice().split_last()?;
        Some(ModifierBuilder(prefix.to_vec()).finish())
    }

    pub(crate) fn account(&self, usage: &mut HeapUsage) {
        if let Some(chain) = &self.0
            && usage.unique(chain)
        {
            usage.boxed(chain.items.as_ref());
            usage.boxed(chain.text.as_ref());
        }
    }

    pub(crate) fn allocation_id(&self) -> Option<*const ()> {
        self.0.as_ref().map(|chain| Rc::as_ptr(chain).cast())
    }
}

/// A by-reference type can only be the outermost layer. Calling `by_ref`
/// finishes the builder, so static chains cannot wrap it again.
///
/// ```compile_fail
/// use pwsh_runtime::TypeModifiers;
/// let invalid = TypeModifiers::builder().by_ref().pointer();
/// ```
///
/// ```compile_fail
/// use pwsh_runtime::TypeModifiers;
/// let invalid = TypeModifiers::builder().array(0).finish();
/// ```
pub struct ModifierBuilder(Vec<TypeModifier>);

impl ModifierBuilder {
    pub fn vector(mut self) -> Self {
        self.0.push(TypeModifier::Vector);
        self
    }

    pub fn array(mut self, rank: ArrayRank) -> Self {
        self.0.push(TypeModifier::Array(rank));
        self
    }

    pub fn pointer(mut self) -> Self {
        self.0.push(TypeModifier::Pointer);
        self
    }

    pub fn by_ref(mut self) -> TypeModifiers {
        self.0.push(TypeModifier::ByRef);
        self.finish()
    }

    pub fn finish(self) -> TypeModifiers {
        if self.0.is_empty() {
            return TypeModifiers::default();
        }
        let mut hash = DefaultHasher::new();
        self.0.hash(&mut hash);
        let mut text = String::new();
        for modifier in &self.0 {
            write!(text, "{modifier}").expect("writing to a String is infallible");
        }
        TypeModifiers(Some(Rc::new(Chain {
            hash: hash.finish(),
            items: self.0.into_boxed_slice(),
            text: text.into_boxed_str(),
        })))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTypeModifiers;

impl fmt::Display for InvalidTypeModifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid CLR type modifiers")
    }
}

impl std::error::Error for InvalidTypeModifiers {}

impl From<TypeModifier> for TypeModifiers {
    fn from(modifier: TypeModifier) -> Self {
        ModifierBuilder(vec![modifier]).finish()
    }
}

impl TryFrom<Vec<TypeModifier>> for TypeModifiers {
    type Error = InvalidTypeModifiers;

    fn try_from(items: Vec<TypeModifier>) -> Result<Self, Self::Error> {
        if let Some((_, prefix)) = items.split_last()
            && prefix.contains(&TypeModifier::ByRef)
        {
            return Err(InvalidTypeModifiers);
        }
        Ok(ModifierBuilder(items).finish())
    }
}

impl std::str::FromStr for TypeModifiers {
    type Err = InvalidTypeModifiers;

    fn from_str(mut name: &str) -> Result<Self, Self::Err> {
        let mut items = Vec::new();
        while !name.is_empty() {
            let (base, modifier) = TypeModifier::split_last(name).ok_or(InvalidTypeModifiers)?;
            items.push(modifier);
            name = base;
        }
        items.reverse();
        Self::try_from(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::static_types::FunctionPointer;
    use crate::static_types::Int32;
    use crate::static_types::Span;

    #[test]
    fn clr_ranks_and_vectors_round_trip_without_aliasing() {
        let vector = TypeModifiers::builder().vector().finish();
        assert_eq!(vector.array_rank().unwrap().get(), 1);
        assert!(vector.is_vector());
        for n in 1..=32 {
            let rank = ArrayRank::new(n).unwrap();
            let array = TypeModifiers::builder().array(rank).finish();
            assert_eq!(array.array_rank(), Some(rank));
            assert_ne!(vector, array);
            assert!(!array.is_vector());
            assert_eq!(array.as_str().parse::<TypeModifiers>(), Ok(array.clone()));
        }
        for n in [0, 33, 257, usize::MAX] {
            assert!(ArrayRank::new(n).is_none());
        }
    }

    #[test]
    fn dynamic_input_cannot_smuggle_an_invalid_chain() {
        for text in [
            "&*", "&&", "&[]", "[]&[,]", "[**]", "[, ]", "[1]", "x[]", "[", "]", "🦀",
        ] {
            assert_eq!(text.parse::<TypeModifiers>(), Err(InvalidTypeModifiers));
        }
        let excessive = format!("[{}]", ",".repeat(32));
        assert!(excessive.parse::<TypeModifiers>().is_err());
        let by_ref = TypeModifiers::builder().pointer().vector().by_ref();
        assert_eq!(by_ref.as_str(), "*[]&");
        assert_eq!("*[]&".parse::<TypeModifiers>().unwrap(), by_ref);
        assert!(by_ref.concat(&TypeModifier::Pointer.into()).is_none());
        assert_eq!(
            TypeModifiers::try_from(vec![TypeModifier::ByRef, TypeModifier::Vector]),
            Err(InvalidTypeModifiers)
        );
    }

    #[test]
    fn wrappers_validate_the_element_and_preserve_inner_identity() {
        let sig = FunctionPointer::<Int32, (), 0>::signature();
        let pointer = sig.with_modifier(TypeModifier::Pointer).unwrap();
        let array = pointer.with_modifier(TypeModifier::Vector).unwrap();
        let terminal = array.with_modifier(TypeModifier::ByRef).unwrap();
        assert_eq!(terminal.element_type(), Some(array));
        assert_eq!(terminal.without_modifiers(), sig);
        assert!(terminal.with_modifier(TypeModifier::Pointer).is_none());
        assert!(sig.element_type().is_none());

        let span = Span::<Int32>::signature();
        assert!(!span.can_be_array_element());
        assert!(span.with_modifier(TypeModifier::Vector).is_none());
        assert!(
            span.with_modifiers(TypeModifiers::builder().vector().pointer().finish())
                .is_none()
        );
        assert!(
            span.with_modifiers(TypeModifiers::builder().pointer().vector().finish())
                .is_some()
        );
    }

    #[test]
    fn deep_chains_use_flat_storage_and_charge_both_buffers_once() {
        std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(|| {
                let text = "*[][*][,]".repeat(8192);
                let chain = text.parse::<TypeModifiers>().unwrap();
                assert_eq!(chain.as_str(), text);
                assert_eq!(chain, text.parse::<TypeModifiers>().unwrap());
                let mut usage = HeapUsage::default();
                chain.account(&mut usage);
                let bytes = size_of::<Chain>()
                    + 2 * size_of::<usize>()
                    + size_of_val(chain.as_slice())
                    + text.len();
                assert_eq!(usage.bytes(), bytes);
                chain.clone().account(&mut usage);
                assert_eq!(usage.bytes(), bytes);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
