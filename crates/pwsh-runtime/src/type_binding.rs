//! Validate dynamic type inputs once, before publishing a signature node.
use crate::AssemblyId;
use crate::DefinitionId;
use crate::TypeId;
use crate::TypeModifier;
use crate::TypeModifiers;
use crate::TypeRef;
use crate::TypeSignature;
use crate::enums::GenericParameterAttributes as Attributes;
use std::fmt;

#[path = "static_types.rs"]
pub mod static_types;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CallingConvention {
    Managed,
    Unmanaged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureError {
    UnknownType,
    InvalidModifier,
    InvalidParameter,
    InvalidReturn,
    InvalidArgument,
    Arity { expected: usize, actual: usize },
    Constraint { index: usize },
}

impl fmt::Display for SignatureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownType => f.write_str("unresolved type"),
            Self::InvalidModifier => f.write_str("invalid type modifier"),
            Self::InvalidParameter => f.write_str("invalid function pointer parameter"),
            Self::InvalidReturn => f.write_str("invalid function pointer result"),
            Self::InvalidArgument => f.write_str("invalid generic argument"),
            Self::Arity { expected, actual } => {
                write!(f, "expected {expected} type arguments, received {actual}")
            }
            Self::Constraint { index } => {
                write!(f, "type argument {index} violates its constraints")
            }
        }
    }
}
impl std::error::Error for SignatureError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Shape {
    Type(TypeId),
    Constructed(DefinitionId),
    Variable(DefinitionId, usize),
    MethodVariable(TypeId, i32, usize, &'static crate::ParameterInfo),
    Function,
    Modified(TypeModifier),
}

impl Shape {
    fn is_definition(self) -> bool {
        matches!(self, Self::Type(id) if id.is_generic_definition())
    }

    fn void(self) -> bool {
        matches!(self, Self::Type(id) if id.is_void())
    }

    fn by_ref_like(self) -> bool {
        match self {
            Self::Type(id) => id.is_by_ref_like(),
            Self::Constructed(d) => d.is_by_ref_like(),
            _ => false,
        }
    }

    fn parameter(self) -> Option<&'static crate::ParameterInfo> {
        match self {
            Self::Variable(owner, i) => Some(&owner.parameters()[i]),
            Self::MethodVariable(_, _, _, info) => Some(info),
            _ => None,
        }
    }

    fn value(self) -> bool {
        match self {
            Self::Type(id) => id.is_value_type(),
            Self::Constructed(d) => d.is_value_type(),
            _ => self
                .parameter()
                .is_some_and(|p| p.flags.contains(Attributes::NON_NULLABLE_VALUE)),
        }
    }

    fn accepts(self, modifier: TypeModifier) -> bool {
        !matches!(self, Self::Modified(TypeModifier::ByRef))
            && !(modifier.array_rank().is_some() && (self.void() || self.by_ref_like()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Classification {
    shape: Shape,
    assembly: AssemblyId,
}

impl Classification {
    fn resolve(ty: TypeRef) -> Result<(TypeRef, Self), SignatureError> {
        let ty = match ty {
            TypeRef::Named(ref n)
                if n.base_id().is_none() && n.contains("[[") && !n.starts_with('!') =>
            {
                TypeRef::Signature(parse_application(n)?)
            }
            other => other,
        };
        let class = match &ty {
            TypeRef::Signature(sig) => Self {
                assembly: sig.assembly(),
                shape: sig.modifiers().last().map_or_else(
                    || {
                        sig.definition_id()
                            .map_or(Shape::Function, Shape::Constructed)
                    },
                    Shape::Modified,
                ),
            },
            TypeRef::Named(name) => Self::named(name, name.base_id())?,
        };
        Ok((ty, class))
    }

    fn named(name: &str, id: Option<TypeId>) -> Result<Self, SignatureError> {
        let mut base = name;
        let mut first = None;
        let mut last = None;
        while let Some((inner, modifier)) = TypeModifier::split_last(base) {
            if modifier == TypeModifier::ByRef && last.is_some() {
                return Err(SignatureError::InvalidModifier);
            }
            first = Some(modifier);
            last.get_or_insert(modifier);
            base = inner;
        }
        let unknown = SignatureError::UnknownType;
        let (shape, assembly) = if let Some(id) = id {
            (Shape::Type(id), id.assembly())
        } else if let Some(key) = base.strip_prefix("!!") {
            let (index, rest) = key.split_once(':').ok_or(unknown)?;
            let (token, owner) = rest.split_once(':').ok_or(unknown)?;
            let id = TypeId::lookup(owner).ok_or(unknown)?;
            let token = position(token)?.try_into().map_err(|_| unknown)?;
            let index = position(index)?;
            let info = id
                .method_parameters(token)
                .and_then(|params| params.get(index))
                .ok_or(unknown)?;
            (Shape::MethodVariable(id, token, index, info), id.assembly())
        } else if let Some(key) = base.strip_prefix('!') {
            let (index, owner) = key.split_once(':').ok_or(unknown)?;
            let def = DefinitionId::lookup(owner).ok_or(unknown)?;
            let index = position(index)?;
            if index >= def.arity() {
                return Err(unknown);
            }
            (Shape::Variable(def, index), def.assembly())
        } else {
            return Err(unknown);
        };
        if first.is_some_and(|m| !shape.accepts(m)) {
            return Err(SignatureError::InvalidModifier);
        }
        Ok(Self {
            shape: last.map_or(shape, Shape::Modified),
            assembly,
        })
    }
}

fn position(text: &str) -> Result<usize, SignatureError> {
    if text.starts_with('+') || text.len() > 1 && text.starts_with('0') {
        return Err(SignatureError::UnknownType);
    }
    text.parse().map_err(|_| SignatureError::UnknownType)
}

// A host can supply an assembly-qualified CLR type via Value::Type. Decode
// each byte once, keeping a stack of unfinished applications. Each inner
// node passes through the same constraints as a direct Rust construction.
fn parse_application(mut text: &str) -> Result<TypeSignature, SignatureError> {
    use SignatureError::UnknownType as Invalid;
    struct Pending {
        definition: DefinitionId,
        args: Vec<GenericArgument>,
    }
    let mut parents = Vec::<Pending>::new();
    let mut completed = None;
    loop {
        let start = if completed.is_none() {
            let mut end = text.find(['[', ']', '*', '&', ',', '@']).ok_or(Invalid)?;
            // A method parameter can belong to a closed declaring type.
            // Treat the owner's arguments as part of the variable identity.
            if text.starts_with("!!") && text[end..].starts_with("[[") {
                let mut depth = 0usize;
                for byte in text[end..].bytes() {
                    end += 1;
                    match byte {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                }
            }
            let (base, tail) = text.split_at(end);
            if let Some(rest) = tail.strip_prefix("[[") {
                let definition = DefinitionId::lookup(base).ok_or(Invalid)?;
                parents.push(Pending {
                    definition,
                    args: Vec::new(),
                });
                text = rest;
                continue;
            }
            if base.is_empty() || parents.is_empty() {
                return Err(Invalid);
            }
            text = tail;
            Some(base)
        } else {
            None
        };
        let suffix = text;
        loop {
            if let Some(rest) = text.strip_prefix(['*', '&']) {
                text = rest;
            } else if text.starts_with('[') {
                text = text.split_once(']').ok_or(Invalid)?.1;
            } else {
                break;
            }
        }
        let suffix = &suffix[..suffix.len() - text.len()];
        let modifiers = suffix
            .parse::<crate::TypeModifiers>()
            .map_err(|_| SignatureError::InvalidModifier)?;
        let constructed = completed
            .take()
            .map(|sig: TypeSignature| {
                sig.with_modifiers(modifiers)
                    .ok_or(SignatureError::InvalidModifier)
            })
            .transpose()?;
        let Some(parent) = parents.last_mut() else {
            let sig = constructed.ok_or(Invalid)?;
            // An optional outer qualifier follows all modifiers and must
            // identify the definition's assembly, regardless of its arguments.
            if !text.is_empty()
                && text.strip_prefix(", ").and_then(AssemblyId::lookup) != Some(sig.assembly())
            {
                return Err(Invalid);
            }
            return Ok(sig);
        };
        let (qualifier, rest) = text.split_once(']').ok_or(Invalid)?;
        let assembly = match qualifier {
            "@C" => AssemblyId::CORE,
            "@P" => AssemblyId::AUTOMATION,
            _ => AssemblyId::lookup(qualifier.strip_prefix(", ").ok_or(Invalid)?).ok_or(Invalid)?,
        };
        let child = if let Some(sig) = constructed {
            TypeRef::Signature(sig)
        } else {
            let base = start.ok_or(Invalid)?;
            let id = TypeId::lookup_in(base, assembly);
            if id.is_none() && !base.starts_with('!') {
                return Err(Invalid);
            }
            TypeRef::Named(crate::NamedType::from_parts(
                format!("{base}{suffix}").into(),
                id,
            ))
        };
        let arg = GenericArgument::try_from(child)?;
        if arg.assembly() != assembly {
            return Err(Invalid);
        }
        parent.args.push(arg);
        if let Some(rest) = rest.strip_prefix(",[") {
            if parent.args.len() >= parent.definition.arity() {
                return Err(Invalid);
            }
            text = rest;
            continue;
        }
        text = rest.strip_prefix(']').ok_or(Invalid)?;
        let parent = parents.pop().ok_or(Invalid)?;
        completed = Some(TypeSignature::generic(parent.definition, parent.args)?);
    }
}

impl TypeRef {
    /// Resolve a dynamic type before applying the next CLR modifier.
    pub fn with_modifier(&self, modifier: TypeModifier) -> Result<Self, SignatureError> {
        let (ty, class) = Classification::resolve(self.clone())?;
        match ty {
            Self::Signature(s) => s
                .with_modifier(modifier)
                .map(Self::Signature)
                .ok_or(SignatureError::InvalidModifier),
            Self::Named(name) => {
                if !class.shape.accepts(modifier) {
                    return Err(SignatureError::InvalidModifier);
                }
                Ok(Self::Named(name.modified(modifier)))
            }
        }
    }

    /// Append a checked chain in one pass. Its first modifier must be
    /// valid for this element, and a terminal byref cannot be wrapped.
    pub fn with_modifiers(&self, modifiers: TypeModifiers) -> Result<Self, SignatureError> {
        let (ty, class) = Classification::resolve(self.clone())?;
        match ty {
            Self::Signature(s) => s
                .modifiers()
                .concat(&modifiers)
                .and_then(|chain| s.with_modifiers(chain))
                .map(Self::Signature)
                .ok_or(SignatureError::InvalidModifier),
            Self::Named(name) => {
                let Some(&first) = modifiers.as_slice().first() else {
                    return Ok(Self::Named(name));
                };
                if !class.shape.accepts(first) {
                    return Err(SignatureError::InvalidModifier);
                }
                Ok(Self::Named(crate::NamedType::from_parts(
                    format!("{}{}", name.as_ref(), modifiers.as_str()).into(),
                    name.base_id(),
                )))
            }
        }
    }

    pub fn assembly(&self) -> Result<AssemblyId, SignatureError> {
        Classification::resolve(self.clone()).map(|(_, c)| c.assembly)
    }
}

/// A parameter excludes void and bare generic definitions.
///
/// ```compile_fail,E0308
/// use pwsh_runtime::{CallingConvention, ReturnType, TypeSignature};
/// fn bad(r: ReturnType) {
///     TypeSignature::function_pointer(r.clone(), vec![r], CallingConvention::Managed);
/// }
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ParameterType(TypeRef);

/// A result may be void, but cannot be a bare generic definition.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ReturnType(TypeRef, AssemblyId);

/// Assembly identity follows the argument, including a wrapped pointer's
/// return type. There is no separate qualifier for the caller to supply.
///
/// ```compile_fail,E0451
/// use pwsh_runtime::{GenericArgument, TypeId, TypeRef};
/// let arg = GenericArgument { ty: TypeRef::from(TypeId::INT32), ..GenericArgument::try_from(TypeRef::from(TypeId::STRING)).unwrap() };
/// ```
/// ```compile_fail,E0308
/// use pwsh_runtime::{DefinitionId, TypeSignature, Value};
/// TypeSignature::generic(DefinitionId::LIST, vec![Value::Null]);
/// ```
#[derive(Clone, Debug, Eq)]
pub struct GenericArgument {
    ty: TypeRef,
    classification: Classification,
}

// Classification caches facts for constraint checks. The child's
// identity is independent of whether it arrived by name or by graph.
impl PartialEq for GenericArgument {
    fn eq(&self, other: &Self) -> bool {
        self.ty == other.ty
    }
}
impl std::hash::Hash for GenericArgument {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.ty.hash(state);
    }
}

impl TryFrom<TypeRef> for ParameterType {
    type Error = SignatureError;
    fn try_from(ty: TypeRef) -> Result<Self, Self::Error> {
        let (ty, c) = Classification::resolve(ty)?;
        let shape = c.shape;
        if shape.void() || shape.is_definition() {
            return Err(SignatureError::InvalidParameter);
        }
        Ok(Self(ty))
    }
}
impl TryFrom<TypeRef> for ReturnType {
    type Error = SignatureError;
    fn try_from(ty: TypeRef) -> Result<Self, Self::Error> {
        let (ty, c) = Classification::resolve(ty)?;
        if c.shape.is_definition() {
            return Err(SignatureError::InvalidReturn);
        }
        Ok(Self(ty, c.assembly))
    }
}
impl TryFrom<TypeRef> for GenericArgument {
    type Error = SignatureError;
    fn try_from(ty: TypeRef) -> Result<Self, Self::Error> {
        let (ty, classification) = Classification::resolve(ty)?;
        let shape = classification.shape;
        if shape.void()
            || matches!(
                shape,
                Shape::Function | Shape::Modified(TypeModifier::Pointer | TypeModifier::ByRef)
            )
        {
            return Err(SignatureError::InvalidArgument);
        }
        Ok(Self { ty, classification })
    }
}
impl ReturnType {
    pub fn as_type(&self) -> &TypeRef {
        &self.0
    }
    pub fn into_type(self) -> TypeRef {
        self.0
    }
    pub fn assembly(&self) -> AssemblyId {
        self.1
    }
}
impl ParameterType {
    pub fn as_type(&self) -> &TypeRef {
        &self.0
    }
    pub fn into_type(self) -> TypeRef {
        self.0
    }
}
impl GenericArgument {
    pub fn as_type(&self) -> &TypeRef {
        &self.ty
    }
    pub fn into_type(self) -> TypeRef {
        self.ty
    }
    pub fn assembly(&self) -> AssemblyId {
        self.classification.assembly
    }
}

struct Requirement(DefinitionId, &'static [usize]);
struct Implementation(DefinitionId, &'static [Operand]);
enum Operand {
    Receiver,
    Slot(usize),
    Named(TypeId),
}
include!(concat!(env!("OUT_DIR"), "/constraints.rs"));

/// A complete application of a generic definition. Its argument list
/// cannot be changed after checking arity, flags and interface constraints.
///
/// ```compile_fail,E0616
/// use pwsh_runtime::GenericBinding;
/// fn change(binding:&mut GenericBinding) { binding.arguments.clear(); }
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct GenericBinding {
    definition: DefinitionId,
    arguments: Vec<GenericArgument>,
}

impl GenericBinding {
    pub fn new(
        definition: DefinitionId,
        arguments: Vec<GenericArgument>,
    ) -> Result<Self, SignatureError> {
        if definition.arity() != arguments.len() {
            return Err(SignatureError::Arity {
                expected: definition.arity(),
                actual: arguments.len(),
            });
        }
        let binding = Self {
            definition,
            arguments,
        };
        for index in 0..definition.arity() {
            if !binding.satisfies(index) {
                return Err(SignatureError::Constraint { index });
            }
        }
        Ok(binding)
    }
    pub const fn definition(&self) -> DefinitionId {
        self.definition
    }
    pub fn arguments(&self) -> &[GenericArgument] {
        &self.arguments
    }
    pub(crate) fn into_parts(self) -> (DefinitionId, Vec<GenericArgument>) {
        (self.definition, self.arguments)
    }

    fn satisfies(&self, index: usize) -> bool {
        let param = &self.definition.parameters()[index];
        let flags = param.flags;
        let arg = &self.arguments[index];
        let shape = arg.classification.shape;
        let ty = match shape {
            Shape::Type(t) => Some(t),
            Shape::Constructed(d) => Some(d.type_id()),
            _ => None,
        };
        let guaranteed = |flag| shape.parameter().is_some_and(|p| p.flags.contains(flag));
        let value = shape.value();
        let delegate = ty
            .or_else(|| shape.parameter()?.class_constraint)
            .is_some_and(TypeId::is_delegate);
        if !flags.contains(Attributes::ALLOW_BY_REF_LIKE) && shape.by_ref_like()
            || flags.contains(Attributes::REFERENCE)
                && !(guaranteed(Attributes::REFERENCE)
                    || delegate
                    || ty.is_some_and(|t| !t.is_value_type())
                    || matches!(shape, Shape::Modified(_)))
            || flags.contains(Attributes::NON_NULLABLE_VALUE)
                && (!value || ty.and_then(TypeId::definition) == Some(DefinitionId::NULLABLE))
            || flags.contains(Attributes::DEFAULT_CONSTRUCTOR)
                && !(value
                    || guaranteed(Attributes::DEFAULT_CONSTRUCTOR)
                    || ty.is_some_and(|t| t.has_default_constructor() && !t.is_abstract()))
            || !value && param.constraints.contains(&"System.ValueType")
            || param.class_constraint.is_some_and(TypeId::is_delegate) && !delegate
        {
            return false;
        }
        REQUIREMENTS[self.definition.index()][index]
            .iter()
            .all(|Requirement(family, slots)| {
                if let Some(p) = shape.parameter() {
                    use crate::type_catalog::ParameterProof;
                    use crate::type_catalog::ProofOperand;
                    return p.guarantees.iter().any(|ParameterProof(d, params)| {
                        family == d
                            && slots.len() == params.len()
                            && slots.iter().zip(*params).all(|(&slot, &operand)| {
                                let actual = self.arguments[slot].classification.shape;
                                match operand {
                                    ProofOperand::Named(id) => actual == Shape::Type(id),
                                    ProofOperand::Variable(i) => match (shape, actual) {
                                        (Shape::Variable(d, _), Shape::Variable(owner, j)) => {
                                            owner == d && i == j
                                        }
                                        (
                                            Shape::MethodVariable(d, t, ..),
                                            Shape::MethodVariable(owner, token, j, _),
                                        ) => owner == d && token == t && i == j,
                                        _ => false,
                                    },
                                }
                            })
                    });
                }
                let Some(t) = ty else { return false };
                let owner = t.definition().map_or(t, DefinitionId::type_id);
                IMPLEMENTATIONS[owner.index()]
                    .iter()
                    .any(|Implementation(d, args)| {
                        family == d
                            && args.len() == slots.len()
                            && args.iter().zip(*slots).all(|(op, &slot)| {
                                let actual = &self.arguments[slot];
                                match op {
                                    Operand::Receiver => actual == arg,
                                    Operand::Named(id) => {
                                        actual.classification.shape == Shape::Type(*id)
                                    }
                                    Operand::Slot(i) => match &arg.ty {
                                        TypeRef::Signature(sig) => {
                                            sig.parameter(*i) == Some(actual.as_type())
                                        }
                                        TypeRef::Named(_) => t
                                            .arguments()
                                            .get(*i)
                                            .and_then(|s| TypeId::lookup(s))
                                            .is_some_and(|id| {
                                                actual.classification.shape == Shape::Type(id)
                                            }),
                                    },
                                }
                            })
                    })
            })
    }
}

#[test]
fn checked_chains_append_to_named_and_shared_elements() {
    use crate::static_types::ByRef;
    use crate::static_types::Int32;
    use crate::static_types::List;
    use crate::static_types::Span;
    use crate::static_types::StaticType;
    use crate::static_types::Void;
    for element in [Int32::type_ref(), List::<Int32>::type_ref()] {
        let pointer = element.with_modifier(TypeModifier::Pointer).unwrap();
        let chain = TypeModifiers::builder().vector().by_ref();
        let result = pointer.with_modifiers(chain.clone()).unwrap();
        assert_eq!(
            result,
            pointer
                .with_modifier(TypeModifier::Vector)
                .unwrap()
                .with_modifier(TypeModifier::ByRef)
                .unwrap()
        );
        assert_eq!(
            result.with_modifiers(chain),
            Err(SignatureError::InvalidModifier)
        );
    }
    for element in [
        ByRef::<Int32>::type_ref(),
        Void::type_ref(),
        Span::<Int32>::type_ref(),
    ] {
        assert_eq!(
            element.with_modifiers(TypeModifiers::builder().vector().by_ref()),
            Err(SignatureError::InvalidModifier)
        );
    }
}
