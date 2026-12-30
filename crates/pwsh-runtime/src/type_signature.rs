//! Constructed CLR types form a shared graph. Its expanded name can
//! be exponentially larger than the signatures that describe it.
use super::TypeModifier;
use super::TypeModifiers;
use super::Value;
use crate::AssemblyId;
use crate::CallingConvention;
use crate::DefinitionId;
use crate::GenericArgument;
use crate::GenericBinding;
use crate::ParameterType;
use crate::ReturnType;
use crate::SignatureError;
use crate::TypeId;
use std::collections::HashSet;
use std::fmt;
use std::hash::DefaultHasher;
use std::hash::Hash;
use std::hash::Hasher;
use std::mem;
use std::rc::Rc;

/// A CLR function pointer or constructed generic type. All children are
/// immutable types, so sharing across sessions retains no heap handles.
#[derive(Clone)]
pub struct TypeSignature {
    node: Rc<Node>,
    modifiers: TypeModifiers,
}

/// A named type preserves its identity even when a generic parameter's
/// display name omits its declaring type and position.
#[derive(Clone, Debug)]
pub struct NamedType(Name, Option<TypeId>);

#[derive(Clone, Debug)]
enum Name {
    Catalog(TypeId),
    Closed(Rc<str>),
    Open(Rc<OpenName>),
}

#[derive(Debug)]
struct OpenName {
    identity: Rc<str>,
    display: Rc<str>,
}

fn parameter_name(base: &str) -> Option<&'static str> {
    if let Some(method) = base.strip_prefix("!!") {
        let (index, rest) = method.split_once(':')?;
        let (token, owner) = rest.split_once(':')?;
        TypeId::lookup(owner)?.method_parameter(token.parse().ok()?, index.parse().ok()?)
    } else {
        let (index, owner) = base.strip_prefix('!')?.split_once(':')?;
        Some(
            DefinitionId::lookup(owner)?
                .parameters()
                .get(index.parse::<usize>().ok()?)?
                .name,
        )
    }
}

impl NamedType {
    pub(crate) fn base_id(&self) -> Option<TypeId> {
        self.1
    }

    pub(crate) fn from_parts(identity: Rc<str>, id: Option<TypeId>) -> Self {
        let mut base = &*identity;
        while let Some((inner, _)) = TypeModifier::split_last(base) {
            base = inner;
        }
        let id = id.or_else(|| TypeId::lookup(base));
        let suffix = &identity[base.len()..];
        if let Some(t) = id
            && t.name() != base
        {
            return Self::from_parts(format!("{}{suffix}", t.name()).into(), Some(t));
        }
        let display = if let Some(d) = id.and_then(TypeId::as_definition) {
            let args = d
                .parameters()
                .iter()
                .map(|p| p.name)
                .collect::<Vec<_>>()
                .join(",");
            Some(format!("{}[{args}]{suffix}", d.name()))
        } else if base.starts_with('!') {
            parameter_name(base).map(|name| format!("{name}{suffix}"))
        } else {
            None
        };
        if let Some(display) = display {
            Self(
                Name::Open(Rc::new(OpenName {
                    identity,
                    display: display.into(),
                })),
                id,
            )
        } else {
            Self(Name::Closed(identity), id)
        }
    }

    pub(crate) fn modified(&self, modifier: TypeModifier) -> Self {
        Self::from_parts(format!("{}{modifier}", self.as_ref()).into(), self.1)
    }

    fn into_identity(self) -> Rc<str> {
        if let Some(id) = self.1
            && TypeId::lookup(id.name()) != Some(id)
        {
            // Preserve a non-default assembly across a PowerShell Value round trip.
            return format!("{}, {}", self.as_ref(), id.assembly().name()).into();
        }
        match self.0 {
            Name::Catalog(id) => id.name().into(),
            Name::Closed(name) => name,
            Name::Open(name) => Rc::clone(&name.identity),
        }
    }
    /// Whether this name contains a generic parameter. Identity and
    /// hashing use the canonical name, independent of display metadata.
    pub fn open(&self) -> bool {
        matches!(self.0, Name::Open(_))
    }

    fn display(&self) -> Option<&str> {
        match &self.0 {
            Name::Catalog(_) | Name::Closed(_) => None,
            Name::Open(name) => Some(&name.display),
        }
    }
    fn account(&self, usage: &mut crate::HeapUsage) {
        match &self.0 {
            Name::Catalog(_) => {}
            Name::Closed(name) => {
                usage.unique(name);
            }
            Name::Open(name) => {
                if usage.unique(name) {
                    usage.unique(&name.identity);
                    usage.unique(&name.display);
                }
            }
        }
    }
}

impl std::ops::Deref for NamedType {
    type Target = str;
    fn deref(&self) -> &str {
        match &self.0 {
            Name::Catalog(id) => id.name(),
            Name::Closed(name) => name,
            Name::Open(name) => &name.identity,
        }
    }
}
impl AsRef<str> for NamedType {
    fn as_ref(&self) -> &str {
        self
    }
}
impl PartialEq for NamedType {
    fn eq(&self, other: &Self) -> bool {
        self.1 == other.1 && **self == **other
    }
}
impl Eq for NamedType {}
impl Hash for NamedType {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.1.hash(state);
        self.as_ref().hash(state);
    }
}
impl From<Rc<str>> for NamedType {
    fn from(name: Rc<str>) -> Self {
        // Only a separator after the final bracket can qualify the whole
        // type. Earlier separators belong to assembly-qualified arguments.
        let tail = name.rfind(']').map_or(0, |i| i + 1);
        if let Some((end, assembly)) = name[tail..].split_once(", ")
            && let Some(a) = AssemblyId::lookup(assembly)
        {
            let ty = &name[..tail + end.len()];
            let mut base = ty;
            while let Some((inner, _)) = TypeModifier::split_last(base) {
                base = inner;
            }
            if let Some(id) = TypeId::lookup_in(base, a) {
                return Self::from_parts(ty.into(), Some(id));
            }
        }
        Self::from_parts(name, None)
    }
}
impl From<&str> for NamedType {
    fn from(name: &str) -> Self {
        Rc::<str>::from(name).into()
    }
}
impl From<String> for NamedType {
    fn from(name: String) -> Self {
        Rc::<str>::from(name).into()
    }
}

/// A type-valued edge of a CLR signature. Only type objects cross the
/// conversion boundary. Resolving a PowerShell string to a type is a
/// separate operation that belongs to the engine.
///
/// ```
/// use pwsh_runtime::{GenericArgument, TypeRef, TypeSignature, Value};
/// use pwsh_runtime::{TypeId, DefinitionId, CallingConvention};
/// let int = TypeRef::from(TypeId::INT32);
/// let pointer = TypeSignature::function_pointer(int.clone().try_into().unwrap(),
///     vec![int.clone().try_into().unwrap()], CallingConvention::Managed);
/// assert_eq!(pointer.return_type(), Some(&int));
/// let argument = GenericArgument::try_from(int).unwrap();
/// let list = TypeSignature::generic(DefinitionId::LIST, vec![argument]).unwrap();
/// let ty = TypeRef::Signature(list);
/// assert_eq!(TypeRef::try_from(Value::from(ty.clone())), Ok(ty));
/// ```
#[derive(Clone, Debug, Eq)]
pub enum TypeRef {
    Named(NamedType),
    Signature(TypeSignature),
}

impl TypeRef {
    /// The exact catalogue row, when the complete type is interned.
    pub fn catalog_id(&self) -> Option<TypeId> {
        let (id, suffix) = self.interned()?;
        suffix.is_empty().then_some(id)
    }

    fn interned(&self) -> Option<(TypeId, &str)> {
        match self {
            Self::Named(n) => {
                let id = n.base_id()?;
                Some((id, n.strip_prefix(id.name())?))
            }
            Self::Signature(s) => Some((s.node.interned?, s.suffix())),
        }
    }
}

impl PartialEq for TypeRef {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Named(a), Self::Named(b)) => a == b,
            (Self::Signature(a), Self::Signature(b)) => a == b,
            _ => self
                .interned()
                .is_some_and(|id| Some(id) == other.interned()),
        }
    }
}
impl Hash for TypeRef {
    fn hash<H: Hasher>(&self, state: &mut H) {
        if let Some(key) = self.interned() {
            key.hash(state);
            return;
        }
        match self {
            Self::Named(n) => n.hash(state),
            Self::Signature(s) => s.hash(state),
        }
    }
}

impl From<TypeId> for TypeRef {
    fn from(id: TypeId) -> Self {
        Self::Named(if id.is_generic_definition() {
            NamedType::from_parts(id.name().into(), Some(id))
        } else {
            NamedType(Name::Catalog(id), Some(id))
        })
    }
}
impl From<&str> for TypeRef {
    fn from(name: &str) -> Self {
        Self::Named(name.into())
    }
}
impl From<String> for TypeRef {
    fn from(name: String) -> Self {
        Self::Named(name.into())
    }
}

impl TypeRef {
    /// Account for shared type metadata once per allocation.
    pub fn account(&self, usage: &mut crate::HeapUsage) {
        match self {
            Self::Named(n) => n.account(usage),
            Self::Signature(s) => s.account(usage),
        }
    }

    /// Name used for assembly lookup. A function pointer belongs to the
    /// assembly of its return type, which can itself be a function pointer.
    pub fn defining_name(&self) -> &str {
        let mut current = self;
        loop {
            match current {
                Self::Named(name) => return name,
                Self::Signature(s) => match s.kind() {
                    Kind::Generic { definition, .. } => return definition.name(),
                    Kind::FunctionPointer { result, .. } => current = result.as_type(),
                },
            }
        }
    }
}

impl TryFrom<Value> for TypeRef {
    type Error = Value;
    fn try_from(value: Value) -> Result<Self, Value> {
        match value {
            Value::Type(name) => Ok(Self::Named(name.into())),
            Value::TypeSignature(s) => Ok(Self::Signature(s)),
            other => Err(other),
        }
    }
}

impl<'a> TryFrom<&'a Value> for TypeRef {
    type Error = &'a Value;
    fn try_from(value: &'a Value) -> Result<Self, Self::Error> {
        match value {
            Value::Type(name) => Ok(Self::Named(Rc::clone(name).into())),
            Value::TypeSignature(s) => Ok(Self::Signature(s.clone())),
            other => Err(other),
        }
    }
}

/// Named values store the canonical identity. Runtime-created signatures
/// retain their graph unless the catalogue already stores the same type.
impl From<TypeRef> for Value {
    fn from(ty: TypeRef) -> Self {
        match ty {
            TypeRef::Named(name) => Self::Type(name.into_identity()),
            TypeRef::Signature(s)
                if let Some(id) = s.node.interned
                    && id.index() < TypeId::MEMBER_COUNT =>
            {
                if s.modifiers.is_empty() {
                    Self::Type(id.name().into())
                } else {
                    Self::Type(format!("{}{}", id.name(), s.suffix()).into())
                }
            }
            TypeRef::Signature(s) => Self::TypeSignature(s),
        }
    }
}

#[derive(Hash)]
enum Kind {
    FunctionPointer {
        result: ReturnType,
        parameters: Vec<ParameterType>,
        convention: CallingConvention,
    },
    Generic {
        definition: DefinitionId,
        arguments: Vec<GenericArgument>,
    },
}

impl Kind {
    fn parameters(&self) -> impl ExactSizeIterator<Item = &TypeRef> + DoubleEndedIterator {
        let n = match self {
            Self::Generic { arguments, .. } => arguments.len(),
            Self::FunctionPointer { parameters, .. } => parameters.len(),
        };
        (0..n).map(|i| match self {
            Self::Generic { arguments, .. } => arguments[i].as_type(),
            Self::FunctionPointer { parameters, .. } => parameters[i].as_type(),
        })
    }

    fn result(&self) -> Option<&TypeRef> {
        match self {
            Self::FunctionPointer { result, .. } => Some(result.as_type()),
            Self::Generic { .. } => None,
        }
    }

    fn children(&self) -> impl Iterator<Item = &TypeRef> {
        self.result().into_iter().chain(self.parameters())
    }
}

struct Node {
    // Taken only when the last Rc is being destroyed. This lets Drop
    // own and dismantle all children without creating a dummy type.
    kind: Option<Kind>,
    interned: Option<TypeId>,
    open: bool,
    units: usize,
    full_name_units: usize,
    hash: u64,
}

// A named leaf may already contain CLR assembly-qualified arguments.
// Yield only the visible slices of "G[[T, Assembly],[U, Assembly]]".
// The original name still identifies the type and supplies its full name.
fn display_parts(mut name: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    std::iter::from_fn(move || {
        for (i, byte) in name.bytes().enumerate() {
            if byte == b'[' && name[i..].starts_with("[[") {
                depth += 1;
                let visible = &name[..=i];
                name = &name[i + 2..];
                return Some(visible);
            }
            if byte != b',' || depth == 0 {
                continue;
            }
            // Keep the comma between arguments. Rank commas in "[,]"
            // and "[,,]" have neither a bracket nor a space after them.
            if name[i..].starts_with(",[") {
                let visible = &name[..=i];
                name = &name[i + 2..];
                return Some(visible);
            }
            if name[i..].starts_with(", ") {
                let Some((_, tail)) = name[i..].split_once(']') else {
                    break;
                };
                if !tail.starts_with(",[") {
                    depth -= 1;
                }
                let visible = &name[..i];
                name = tail;
                return Some(visible);
            }
        }
        (!name.is_empty()).then(|| mem::take(&mut name))
    })
}

impl TypeSignature {
    pub(super) fn allocation_ids(&self) -> (*const (), Option<*const ()>) {
        (
            Rc::as_ptr(&self.node).cast(),
            self.modifiers.allocation_id(),
        )
    }

    fn kind(&self) -> &Kind {
        self.node
            .kind
            .as_ref()
            .expect("a live signature owns its type")
    }

    pub(super) fn account(&self, usage: &mut crate::HeapUsage) {
        let mut pending = vec![self];
        while let Some(sig) = pending.pop() {
            sig.modifiers.account(usage);
            if !usage.unique(&sig.node) {
                continue;
            }
            match sig.kind() {
                Kind::FunctionPointer { parameters, .. } => {
                    usage.add_items::<ParameterType>(parameters.capacity())
                }
                Kind::Generic { arguments, .. } => {
                    usage.add_items::<GenericArgument>(arguments.capacity());
                }
            }
            for child in sig.kind().children() {
                match child {
                    TypeRef::Named(name) => name.account(usage),
                    TypeRef::Signature(s) => pending.push(s),
                }
            }
        }
    }

    /// Only position-checked types can enter a signature.
    ///
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{CallingConvention, Handle, ReturnType, TypeSignature, Value};
    /// fn invalid(result: ReturnType, handle: Handle) {
    ///     TypeSignature::function_pointer(result, vec![Value::Object(handle)], CallingConvention::Managed);
    /// }
    /// ```
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{CallingConvention, TypeSignature, Value};
    /// TypeSignature::function_pointer(Value::Type("System.Int32".into()), vec![], CallingConvention::Managed);
    /// ```
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{CallingConvention, ReturnType, TypeSignature, Value};
    /// fn invalid(result: ReturnType) {
    ///     TypeSignature::function_pointer(result, vec![Value::Int32(1)], CallingConvention::Managed);
    /// }
    /// ```
    pub fn function_pointer(
        result: ReturnType,
        parameters: Vec<ParameterType>,
        convention: CallingConvention,
    ) -> Self {
        Self::build(Kind::FunctionPointer {
            result,
            parameters,
            convention,
        })
    }

    /// Check dynamically selected arguments against the generated definition.
    ///
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{DefinitionId, TypeSignature, Value};
    /// TypeSignature::generic(DefinitionId::LIST, vec![Value::Boolean(true)]);
    /// ```
    /// ```compile_fail,E0308
    /// use pwsh_runtime::TypeSignature;
    /// TypeSignature::generic("List", vec![]);
    /// ```
    pub fn generic(
        definition: DefinitionId,
        arguments: Vec<GenericArgument>,
    ) -> Result<Self, SignatureError> {
        GenericBinding::new(definition, arguments).map(Self::from)
    }

    /// The defining assembly is inherited by compound types.
    pub fn assembly(&self) -> AssemblyId {
        match self.kind() {
            Kind::Generic { definition, .. } => definition.assembly(),
            Kind::FunctionPointer { result, .. } => result.assembly(),
        }
    }

    fn build(kind: Kind) -> Self {
        let mut hash = DefaultHasher::new();
        kind.hash(&mut hash);
        let separators = kind.parameters().len().saturating_sub(1);
        let (mut units, mut full_name_units) = match &kind {
            Kind::Generic {
                definition,
                arguments,
                ..
            } => {
                let base = 2usize
                    .saturating_add(separators)
                    .saturating_add(definition.name().encode_utf16().count());
                let full = arguments.iter().fold(base, |n, arg| {
                    n.saturating_add(4)
                        .saturating_add(arg.assembly().name().encode_utf16().count())
                });
                (base, full)
            }
            Kind::FunctionPointer { .. } => {
                let base = 2usize.saturating_add(separators.saturating_mul(2));
                (base, base)
            }
        };
        let mut open = false;
        for ty in kind.children() {
            let (display, full) = match ty {
                TypeRef::Named(name) => {
                    let full = name.encode_utf16().count();
                    let display = if let Some(text) = name.display() {
                        open = true;
                        text.encode_utf16().count()
                    } else if name.contains("[[") {
                        display_parts(name)
                            .map(|part| part.encode_utf16().count())
                            .sum()
                    } else {
                        full
                    };
                    (display, full)
                }
                TypeRef::Signature(s) => {
                    open |= s.open();
                    (s.units(), s.full_name_units())
                }
            };
            units = units.saturating_add(display);
            full_name_units = full_name_units.saturating_add(full);
        }
        Self {
            node: Rc::new(Node {
                interned: match &kind {
                    Kind::Generic {
                        definition,
                        arguments,
                    } => definition.application(arguments),
                    Kind::FunctionPointer { .. } => None,
                },
                kind: Some(kind),
                open,
                units,
                full_name_units,
                hash: hash.finish(),
            }),
            modifiers: TypeModifiers::default(),
        }
    }

    /// The closed catalogue row for this application, if one exists.
    pub fn catalog_id(&self) -> Option<TypeId> {
        self.node.interned.filter(|_| self.modifiers.is_empty())
    }

    /// The named definition of a generic type. Function pointers have none.
    pub fn definition(&self) -> Option<&'static str> {
        self.definition_id().map(|d| d.name())
    }
    pub fn definition_id(&self) -> Option<DefinitionId> {
        match self.kind() {
            Kind::Generic { definition, .. } => Some(*definition),
            Kind::FunctionPointer { .. } => None,
        }
    }
    pub fn open(&self) -> bool {
        self.node.open
    }
    /// The result of a function pointer. Generic definitions have no return type.
    pub fn return_type(&self) -> Option<&TypeRef> {
        self.kind().result()
    }
    pub fn parameter(&self, index: usize) -> Option<&TypeRef> {
        match self.kind() {
            Kind::Generic { arguments, .. } => arguments.get(index).map(GenericArgument::as_type),
            Kind::FunctionPointer { parameters, .. } => {
                parameters.get(index).map(ParameterType::as_type)
            }
        }
    }
    /// Borrow each function parameter or generic argument in declaration order.
    pub fn parameters(&self) -> impl ExactSizeIterator<Item = &TypeRef> + DoubleEndedIterator {
        self.kind().parameters()
    }
    pub fn calling_convention(&self) -> Option<CallingConvention> {
        match self.kind() {
            Kind::FunctionPointer { convention, .. } => Some(*convention),
            Kind::Generic { .. } => None,
        }
    }
    pub fn unmanaged(&self) -> bool {
        self.calling_convention() == Some(CallingConvention::Unmanaged)
    }

    /// The UTF-16 length of the displayed signature, saturating at usize::MAX.
    pub fn units(&self) -> usize {
        self.node
            .units
            .saturating_add(self.modifiers.as_str().len())
    }

    /// UTF-16 length including assembly-qualified generic arguments.
    pub fn full_name_units(&self) -> usize {
        self.node
            .full_name_units
            .saturating_add(self.modifiers.as_str().len())
    }

    /// Expand the full name after checking [Self::full_name_units] against
    /// any applicable host limits.
    pub fn full_name(&self) -> String {
        let mut text = String::new();
        self.write_name(&mut text, true)
            .expect("writing to a String cannot fail");
        text
    }

    pub fn modifiers(&self) -> &TypeModifiers {
        &self.modifiers
    }

    /// The canonical CLR spelling of [Self::modifiers].
    pub fn suffix(&self) -> &str {
        self.modifiers.as_str()
    }

    /// Replace the modifiers without copying the underlying signature.
    /// CLR arrays cannot contain a byref-like value directly.
    pub fn with_modifiers(&self, modifiers: TypeModifiers) -> Option<Self> {
        if modifiers
            .as_slice()
            .first()
            .is_some_and(|m| m.array_rank().is_some())
            && self.definition_id().is_some_and(|id| id.is_by_ref_like())
        {
            return None;
        }
        Some(Self {
            node: self.node.clone(),
            modifiers,
        })
    }

    pub fn can_be_array_element(&self) -> bool {
        self.modifiers.last() != Some(TypeModifier::ByRef)
            && (!self.modifiers.is_empty()
                || !self.definition_id().is_some_and(|id| id.is_by_ref_like()))
    }

    /// Apply a reflected modifier, rejecting invalid element types.
    pub fn with_modifier(&self, modifier: TypeModifier) -> Option<Self> {
        self.with_modifiers(self.modifiers.extend(&[modifier])?)
    }

    pub(crate) fn append_static(mut self, modifier: crate::static_types::StaticModifier) -> Self {
        self.modifiers = self.modifiers.append_static(modifier);
        self
    }

    pub fn without_modifiers(&self) -> Self {
        Self {
            node: self.node.clone(),
            modifiers: TypeModifiers::default(),
        }
    }

    pub fn element_type(&self) -> Option<Self> {
        Some(Self {
            node: self.node.clone(),
            modifiers: self.modifiers.peeled()?,
        })
    }
}

impl Hash for TypeSignature {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash.hash(state);
        self.modifiers.hash(state);
    }
}

impl fmt::Debug for TypeSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypeSignature")
            .field("generic", &self.definition().is_some())
            .field("unmanaged", &self.unmanaged())
            .field("parameter_count", &self.parameters().len())
            .field("units", &self.units())
            .finish_non_exhaustive()
    }
}

impl PartialEq for TypeSignature {
    fn eq(&self, other: &Self) -> bool {
        if Rc::ptr_eq(&self.node, &other.node) {
            return self.modifiers == other.modifiers;
        }
        let mut pending = vec![(self, other)];
        let mut seen = HashSet::new();
        while let Some((a, b)) = pending.pop() {
            if a.modifiers != b.modifiers {
                return false;
            }
            if Rc::ptr_eq(&a.node, &b.node) {
                continue;
            }
            if a.node.hash != b.node.hash || a.parameters().len() != b.parameters().len() {
                return false;
            }
            // Independently built graphs can have different sharing.
            if !seen.insert((Rc::as_ptr(&a.node), Rc::as_ptr(&b.node))) {
                continue;
            }
            match (a.kind(), b.kind()) {
                (
                    Kind::Generic {
                        definition: x,
                        arguments: l,
                    },
                    Kind::Generic {
                        definition: y,
                        arguments: r,
                    },
                ) if x == y && l.iter().zip(r).all(|(l, r)| l.assembly() == r.assembly()) => {}
                (
                    Kind::FunctionPointer { convention: x, .. },
                    Kind::FunctionPointer { convention: y, .. },
                ) if x == y => {}
                _ => return false,
            }
            for pair in a.kind().children().zip(b.kind().children()) {
                match pair {
                    (TypeRef::Signature(x), TypeRef::Signature(y)) => pending.push((x, y)),
                    (x, y) if x == y => {}
                    _ => return false,
                }
            }
        }
        true
    }
}

impl Eq for TypeSignature {}

impl fmt::Display for TypeSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_name(f, false)
    }
}

impl TypeSignature {
    fn write_name(&self, f: &mut impl fmt::Write, full: bool) -> fmt::Result {
        enum Part<'a> {
            Text(&'a str),
            Name(&'a str),
            Signature(&'a TypeSignature),
        }
        fn ty(value: &TypeRef, full: bool) -> Part<'_> {
            match value {
                TypeRef::Named(name) if !full && let Some(display) = name.display() => {
                    Part::Text(display)
                }
                TypeRef::Named(name) => Part::Name(name),
                TypeRef::Signature(signature) => Part::Signature(signature),
            }
        }
        let mut work = vec![Part::Signature(self)];
        while let Some(part) = work.pop() {
            match part {
                Part::Name(name) if !full && name.contains("[[") => {
                    for part in display_parts(name) {
                        f.write_str(part)?;
                    }
                }
                Part::Text(text) | Part::Name(text) => f.write_str(text)?,
                Part::Signature(signature) => {
                    // The CLR display name omits the calling convention.
                    work.push(Part::Text(signature.suffix()));
                    match signature.kind() {
                        Kind::FunctionPointer {
                            result, parameters, ..
                        } => {
                            work.push(Part::Text(")"));
                            for (i, p) in parameters.iter().enumerate().rev() {
                                work.push(ty(p.as_type(), full));
                                if i > 0 {
                                    work.push(Part::Text(", "));
                                }
                            }
                            work.push(Part::Text("("));
                            work.push(ty(result.as_type(), full));
                        }
                        Kind::Generic {
                            definition,
                            arguments,
                            ..
                        } => {
                            work.push(Part::Text("]"));
                            for (i, arg) in arguments.iter().enumerate().rev() {
                                if full {
                                    work.push(Part::Text("]"));
                                    work.push(Part::Text(arg.assembly().name()));
                                    work.push(Part::Text(", "));
                                }
                                work.push(ty(arg.as_type(), full));
                                if full {
                                    work.push(Part::Text("["));
                                }
                                if i > 0 {
                                    work.push(Part::Text(","));
                                }
                            }
                            work.push(Part::Text("["));
                            work.push(Part::Text(definition.name()));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl From<GenericBinding> for TypeSignature {
    fn from(binding: GenericBinding) -> Self {
        let (definition, arguments) = binding.into_parts();
        Self::build(Kind::Generic {
            definition,
            arguments,
        })
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let Some(mut kind) = self.kind.take() else {
            return;
        };
        let mut pending = Vec::new();
        loop {
            let mut detach = |child| {
                if let TypeRef::Signature(ty) = child
                    && let Some(mut node) = Rc::into_inner(ty.node)
                    && let Some(next) = node.kind.take()
                {
                    pending.push(next);
                }
            };
            match kind {
                Kind::Generic { arguments, .. } => arguments
                    .into_iter()
                    .for_each(|arg| detach(arg.into_type())),
                Kind::FunctionPointer {
                    result, parameters, ..
                } => {
                    detach(result.into_type());
                    parameters.into_iter().for_each(|p| detach(p.into_type()));
                }
            }
            let Some(next) = pending.pop() else { break };
            kind = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Object;
    use crate::Order;
    use crate::Session;

    fn pointer(
        result: TypeRef,
        params: Vec<TypeRef>,
        convention: CallingConvention,
    ) -> TypeSignature {
        TypeSignature::function_pointer(
            result.try_into().unwrap(),
            params.into_iter().map(|p| p.try_into().unwrap()).collect(),
            convention,
        )
    }

    fn int() -> TypeRef {
        TypeRef::Named("System.Int32".into())
    }

    #[test]
    fn signatures_accept_only_types_and_display_nested_modifiers() {
        assert_eq!(TypeRef::try_from(Value::Null), Err(Value::Null));
        assert_eq!(TypeRef::try_from(Value::Int32(1)), Err(Value::Int32(1)));
        let managed = pointer(int(), vec![int(), int()], CallingConvention::Managed);
        let other = pointer(int(), vec![int(), int()], CallingConvention::Unmanaged);
        assert_ne!(managed, other);
        assert_eq!(
            managed.to_string(),
            "System.Int32(System.Int32, System.Int32)"
        );
        assert_eq!(managed.to_string(), other.to_string());
        assert_eq!(other.suffix(), "");
        let wrapped = other
            .with_modifier(TypeModifier::Pointer)
            .unwrap()
            .with_modifiers(TypeModifiers::builder().vector().by_ref())
            .unwrap();
        assert_eq!(wrapped.suffix(), "[]&");
        assert_ne!(wrapped, other);
        assert_eq!(wrapped.without_modifiers(), other);
        assert!(Rc::ptr_eq(&wrapped.node, &other.node));
        let outer = pointer(
            TypeRef::from(TypeId::VOID),
            vec![TypeRef::Signature(wrapped)],
            CallingConvention::Unmanaged,
        );
        let text = "System.Void(System.Int32(System.Int32, System.Int32)[]&)";
        assert_eq!(outer.to_string(), text);
        assert_eq!(outer.units(), text.encode_utf16().count());
    }

    #[test]
    fn typed_edges_round_trip_without_capturing_session_handles() {
        let mut session = Session::default();
        let mut frame = session.frame();
        let h = frame.dictionary(Order::Ordered);
        for value in [
            Value::Object(h),
            Value::Null,
            Value::AutomationNull,
            Value::String("System.String".into()),
        ] {
            assert_eq!(TypeRef::try_from(&value), Err(&value));
            assert_eq!(TypeRef::try_from(value.clone()), Err(value));
        }
        let ty = pointer(int(), vec![int()], CallingConvention::Unmanaged);
        let dynamic = Value::TypeSignature(ty.clone());
        for child in [
            TypeRef::try_from(&dynamic).unwrap(),
            TypeRef::try_from(dynamic.clone()).unwrap(),
        ] {
            let TypeRef::Signature(ref child_sig) = child else {
                panic!()
            };
            assert!(Rc::ptr_eq(&ty.node, &child_sig.node));
            assert_eq!(Value::from(child), dynamic);
        }
    }

    #[test]
    fn full_names_qualify_each_generic_argument_including_nested_types() {
        let inner = TypeSignature::generic(DefinitionId::LIST, vec![int().try_into().unwrap()])
            .unwrap()
            .with_modifier(TypeModifier::Vector)
            .unwrap();
        let pair = DefinitionId::IALTERNATE_EQUALITY_COMPARER;
        let second = TypeRef::from("!0:System.Collections.Generic.List`1");
        let generic = TypeSignature::generic(
            pair,
            vec![
                TypeRef::Signature(inner).try_into().unwrap(),
                second.try_into().unwrap(),
            ],
        )
        .unwrap()
        .with_modifier(TypeModifier::ByRef)
        .unwrap();
        assert_eq!(generic.definition(), Some(pair.name()));
        assert!(generic.return_type().is_none());
        assert!(generic.open());
        assert!(!generic.unmanaged());
        let display = format!(
            "{}[System.Collections.Generic.List`1[System.Int32][],T]&",
            pair.name()
        );
        let core = AssemblyId::CORE.name();
        let full = format!(
            "{}[[System.Collections.Generic.List`1[[System.Int32, {core}]][], {core}],[!0:System.Collections.Generic.List`1, {core}]]&",
            pair.name()
        );
        assert_eq!(generic.to_string(), display);
        assert_eq!(generic.units(), display.encode_utf16().count());
        assert_eq!(generic.full_name(), full);
        assert_eq!(generic.full_name_units(), full.encode_utf16().count());
    }

    #[test]
    fn named_leaves_hide_assemblies_only_in_display_names() {
        let core = AssemblyId::CORE.name();
        let list = format!("System.Collections.Generic.List`1[[System.Int32, {core}]]");
        let pair = DefinitionId::IALTERNATE_EQUALITY_COMPARER.name();
        let nested = format!("{pair}[[{list}[], {core}],[System.String[,], {core}]][]*");
        let leaf = TypeRef::Named(nested.clone().into());
        let pointer = pointer(leaf.clone(), vec![], CallingConvention::Managed);
        let display = format!(
            "{pair}[System.Collections.Generic.List`1[System.Int32][],System.String[,]][]*()"
        );
        assert_eq!(
            display_parts("Pair`2[[X😀[,], Other],[Y, Core]]").collect::<String>(),
            "Pair`2[X😀[,],Y]"
        );
        assert!(matches!(pointer.return_type(), Some(TypeRef::Signature(_))));
        assert_eq!(pointer.to_string(), display);
        assert_eq!(pointer.units(), display.encode_utf16().count());
        assert_eq!(pointer.full_name(), format!("{nested}()"));
        assert_eq!(pointer.full_name_units(), nested.encode_utf16().count() + 2);
    }

    #[test]
    fn generic_dags_share_arguments_and_full_names_are_iterative() {
        fn deep(aliases: bool) -> TypeSignature {
            let mut ty = int();
            for _ in 0..10_000 {
                let args = if aliases {
                    vec![ty.clone(), ty]
                } else {
                    vec![ty]
                };
                let args = args
                    .into_iter()
                    .map(|ty| GenericArgument::try_from(ty).unwrap())
                    .collect();
                ty = TypeRef::Signature(
                    TypeSignature::generic(
                        if aliases {
                            DefinitionId::IALTERNATE_EQUALITY_COMPARER
                        } else {
                            DefinitionId::LIST
                        },
                        args,
                    )
                    .unwrap(),
                );
            }
            let TypeRef::Signature(generic) = ty else {
                unreachable!()
            };
            generic
        }
        std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(|| {
                let shared = deep(true);
                assert_eq!(shared.units(), usize::MAX);
                assert_eq!(shared.full_name_units(), usize::MAX);
                assert_eq!(shared, deep(true));
                let linear = deep(false);
                assert_eq!(
                    linear.full_name(),
                    format!(
                        "{}System.Int32{}",
                        format!("{}[[", DefinitionId::LIST.name()).repeat(10_000),
                        format!(", {}]]", AssemblyId::CORE.name()).repeat(10_000)
                    )
                );
                assert_eq!(linear.full_name_units(), linear.full_name().len());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn structural_keys_and_type_array_elements() {
        let pointer = || {
            Value::TypeSignature(
                pointer(int(), vec![], CallingConvention::Managed)
                    .with_modifier(TypeModifier::Pointer)
                    .unwrap(),
            )
        };
        let mut session = Session::default();
        let mut frame = session.frame();
        frame.typed_array("Type", vec![1], vec![pointer()]).unwrap();
        let map = frame.dictionary(Order::Unordered);
        // Force indexed lookup with an independently constructed key.
        for n in 0..16 {
            frame.set_key(map, Value::Int32(n), Value::Null).unwrap();
        }
        frame.set_key(map, pointer(), Value::Int32(42)).unwrap();
        let Object::Dictionary(dictionary) = frame.inspect(map).unwrap() else {
            unreachable!();
        };
        assert_eq!(
            dictionary.get_key(frame.key(&pointer())),
            Some(&Value::Int32(42))
        );
    }

    #[test]
    fn deep_graphs_compare_render_and_drop_on_a_small_stack() {
        fn deep(aliases: bool) -> TypeSignature {
            let mut ty = int();
            for _ in 0..10_000 {
                let args = if aliases { vec![ty.clone()] } else { vec![] };
                ty = TypeRef::Signature(pointer(ty, args, CallingConvention::Unmanaged));
            }
            let TypeRef::Signature(pointer) = ty else {
                unreachable!()
            };
            pointer
        }
        std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(|| {
                let a = deep(true);
                let b = deep(true);
                assert_eq!(a.units(), usize::MAX);
                assert_eq!(
                    a.with_modifier(TypeModifier::Vector).unwrap().units(),
                    usize::MAX
                );
                assert_eq!(a, b);
                assert!(format!("{a:?}").len() < 128);
                let linear = deep(false);
                assert_eq!(
                    linear.to_string(),
                    format!("System.Int32{}", "()".repeat(10_000))
                );
                assert_eq!(linear.units(), 20_012);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
