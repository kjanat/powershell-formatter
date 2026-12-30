//! Constructed CLR types form a shared graph. Its expanded name can
//! be exponentially larger than the signatures that describe it.
use super::Value;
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
    suffix: Option<Rc<Suffix>>,
}

#[derive(PartialEq, Eq)]
struct Suffix {
    hash: u64,
    units: usize,
    text: Box<str>,
}

/// A named type preserves its identity even when a generic parameter's
/// display name omits its declaring type and position.
#[derive(Clone, Debug)]
pub struct NamedType(Name);

#[derive(Clone, Debug)]
enum Name {
    Closed(Rc<str>),
    Open(Rc<OpenName>),
}

#[derive(Debug)]
struct OpenName {
    identity: Rc<str>,
    display: Rc<str>,
}

impl NamedType {
    /// Mark this name as containing generic parameters, using the
    /// declaring metadata to resolve their display names.
    pub fn with_parameters(self, display: Rc<str>) -> Self {
        Self(Name::Open(Rc::new(OpenName {
            identity: self.into_identity(),
            display,
        })))
    }
    fn into_identity(self) -> Rc<str> {
        match self.0 {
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
            Name::Closed(_) => None,
            Name::Open(name) => Some(&name.display),
        }
    }
    fn account(&self, usage: &mut crate::HeapUsage) {
        match &self.0 {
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
        **self == **other
    }
}
impl Eq for NamedType {}
impl Hash for NamedType {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_ref().hash(state);
    }
}
impl From<Rc<str>> for NamedType {
    fn from(name: Rc<str>) -> Self {
        Self(Name::Closed(name))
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
/// let int = TypeRef::Named("System.Int32".into());
/// let pointer = TypeSignature::function_pointer(int.clone(), vec![int.clone()], false);
/// assert_eq!(pointer.return_type(), Some(&int));
/// let argument = GenericArgument { ty: int, assembly: "System.Private.CoreLib" };
/// let list = TypeSignature::generic("System.Collections.Generic.List`1".into(), vec![argument]);
/// let ty = TypeRef::Signature(list);
/// assert_eq!(TypeRef::try_from(Value::from(ty.clone())), Ok(ty));
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum TypeRef {
    Named(NamedType),
    Signature(TypeSignature),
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
                    Kind::Generic { definition, .. } => return definition,
                    Kind::FunctionPointer { result, .. } => current = result,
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

/// Named values store the canonical identity. The engine resolves open-name
/// display metadata again when binding a named value into a signature.
/// Constructed signatures retain their complete graph.
impl From<TypeRef> for Value {
    fn from(ty: TypeRef) -> Self {
        match ty {
            TypeRef::Named(name) => Self::Type(name.into_identity()),
            TypeRef::Signature(s) => Self::TypeSignature(s),
        }
    }
}

/// A generic argument always travels with its assembly qualifier.
///
/// ```compile_fail,E0308
/// use pwsh_runtime::{GenericArgument, Value};
/// let _ = GenericArgument { ty: Value::Null, assembly: "Core" };
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct GenericArgument {
    pub ty: TypeRef,
    pub assembly: &'static str,
}

#[derive(Hash)]
enum Kind {
    FunctionPointer {
        result: TypeRef,
        parameters: Vec<TypeRef>,
        unmanaged: bool,
    },
    Generic {
        definition: Rc<str>,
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
            Self::Generic { arguments, .. } => &arguments[i].ty,
            Self::FunctionPointer { parameters, .. } => &parameters[i],
        })
    }

    fn result(&self) -> Option<&TypeRef> {
        match self {
            Self::FunctionPointer { result, .. } => Some(result),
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
            self.suffix.as_ref().map(|s| Rc::as_ptr(s).cast()),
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
            if let Some(suffix) = &sig.suffix
                && usage.unique(suffix)
            {
                usage.add_bytes(suffix.text.len());
            }
            if !usage.unique(&sig.node) {
                continue;
            }
            match sig.kind() {
                Kind::FunctionPointer { parameters, .. } => {
                    usage.add_items::<TypeRef>(parameters.capacity())
                }
                Kind::Generic {
                    definition,
                    arguments,
                    ..
                } => {
                    usage.unique(definition);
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

    /// Build a function pointer with a typed result and typed parameters.
    /// A session object cannot be embedded in the signature.
    ///
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{Handle, TypeRef, TypeSignature, Value};
    /// fn invalid(handle: Handle) -> TypeSignature {
    ///     let result = TypeRef::Named("System.Void".into());
    ///     TypeSignature::function_pointer(result, vec![Value::Object(handle)], false)
    /// }
    /// ```
    ///
    /// Even a dynamic type value must be converted at the boundary.
    ///
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{TypeSignature, Value};
    /// TypeSignature::function_pointer(Value::Type("System.Int32".into()), vec![], false);
    /// ```
    ///
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{TypeRef, TypeSignature, Value};
    /// let result = TypeRef::Named("System.Void".into());
    /// TypeSignature::function_pointer(result, vec![Value::Int32(1)], false);
    /// ```
    pub fn function_pointer(result: TypeRef, parameters: Vec<TypeRef>, unmanaged: bool) -> Self {
        Self::build(Kind::FunctionPointer {
            result,
            parameters,
            unmanaged,
        })
    }

    /// Build a constructed type from a named definition and qualified arguments.
    ///
    /// ```compile_fail,E0308
    /// use pwsh_runtime::{TypeSignature, Value};
    /// TypeSignature::generic("List".into(), vec![Value::Boolean(true)]);
    /// ```
    pub fn generic(definition: Rc<str>, arguments: Vec<GenericArgument>) -> Self {
        Self::build(Kind::Generic {
            definition,
            arguments,
        })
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
                    .saturating_add(definition.encode_utf16().count());
                let full = arguments.iter().fold(base, |n, arg| {
                    n.saturating_add(4)
                        .saturating_add(arg.assembly.encode_utf16().count())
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
                kind: Some(kind),
                open,
                units,
                full_name_units,
                hash: hash.finish(),
            }),
            suffix: None,
        }
    }

    /// The named definition of a generic type. Function pointers have none.
    pub fn definition(&self) -> Option<&str> {
        match self.kind() {
            Kind::Generic { definition, .. } => Some(definition),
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
            Kind::Generic { arguments, .. } => arguments.get(index).map(|a| &a.ty),
            Kind::FunctionPointer { parameters, .. } => parameters.get(index),
        }
    }
    /// Borrow each function parameter or generic argument in declaration order.
    pub fn parameters(&self) -> impl ExactSizeIterator<Item = &TypeRef> + DoubleEndedIterator {
        self.kind().parameters()
    }
    pub fn unmanaged(&self) -> bool {
        matches!(
            self.kind(),
            Kind::FunctionPointer {
                unmanaged: true,
                ..
            }
        )
    }

    /// The UTF-16 length of the displayed signature, saturating at usize::MAX.
    pub fn units(&self) -> usize {
        self.node
            .units
            .saturating_add(self.suffix.as_ref().map_or(0, |s| s.units))
    }

    /// UTF-16 length including assembly-qualified generic arguments.
    pub fn full_name_units(&self) -> usize {
        self.node
            .full_name_units
            .saturating_add(self.suffix.as_ref().map_or(0, |s| s.units))
    }

    /// Expand the full name after checking [Self::full_name_units] against
    /// any applicable host limits.
    pub fn full_name(&self) -> String {
        let mut text = String::new();
        self.write_name(&mut text, true)
            .expect("writing to a String cannot fail");
        text
    }

    /// The array, pointer, or by-reference modifiers after the signature.
    pub fn suffix(&self) -> &str {
        self.suffix.as_ref().map_or("", |s| &s.text)
    }

    /// Replace the modifiers without copying the underlying signature.
    pub fn with_suffix(&self, suffix: &str) -> Self {
        if self.suffix() == suffix {
            return self.clone();
        }
        let suffix = (!suffix.is_empty()).then(|| {
            let mut hash = DefaultHasher::new();
            suffix.hash(&mut hash);
            Rc::new(Suffix {
                hash: hash.finish(),
                units: suffix.encode_utf16().count(),
                text: suffix.into(),
            })
        });
        Self {
            node: self.node.clone(),
            suffix,
        }
    }
}

impl Hash for TypeSignature {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash.hash(state);
        self.suffix.as_ref().map(|s| s.hash).hash(state);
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
            return self.suffix == other.suffix;
        }
        let mut pending = vec![(self, other)];
        let mut seen = HashSet::new();
        while let Some((a, b)) = pending.pop() {
            if a.suffix != b.suffix {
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
                ) if x == y && l.iter().zip(r).all(|(l, r)| l.assembly == r.assembly) => {}
                (
                    Kind::FunctionPointer { unmanaged: x, .. },
                    Kind::FunctionPointer { unmanaged: y, .. },
                ) if x == y => {}
                _ => return false,
            }
            for pair in a.kind().children().zip(b.kind().children()) {
                match pair {
                    (TypeRef::Named(x), TypeRef::Named(y)) if x == y => {}
                    (TypeRef::Signature(x), TypeRef::Signature(y)) => pending.push((x, y)),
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
                                work.push(ty(p, full));
                                if i > 0 {
                                    work.push(Part::Text(", "));
                                }
                            }
                            work.push(Part::Text("("));
                            work.push(ty(result, full));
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
                                    work.push(Part::Text(arg.assembly));
                                    work.push(Part::Text(", "));
                                }
                                work.push(ty(&arg.ty, full));
                                if full {
                                    work.push(Part::Text("["));
                                }
                                if i > 0 {
                                    work.push(Part::Text(","));
                                }
                            }
                            work.push(Part::Text("["));
                            work.push(Part::Text(definition));
                        }
                    }
                }
            }
        }
        Ok(())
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
                Kind::Generic { arguments, .. } => {
                    arguments.into_iter().for_each(|arg| detach(arg.ty))
                }
                Kind::FunctionPointer {
                    result, parameters, ..
                } => {
                    detach(result);
                    parameters.into_iter().for_each(detach);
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

    fn int() -> TypeRef {
        TypeRef::Named("System.Int32".into())
    }

    #[test]
    fn signatures_accept_only_types_and_display_nested_modifiers() {
        assert_eq!(TypeRef::try_from(Value::Null), Err(Value::Null));
        assert_eq!(TypeRef::try_from(Value::Int32(1)), Err(Value::Int32(1)));
        let managed = TypeSignature::function_pointer(int(), vec![int(), int()], false);
        let other = TypeSignature::function_pointer(int(), vec![int(), int()], true);
        assert_ne!(managed, other);
        assert_eq!(
            managed.to_string(),
            "System.Int32(System.Int32, System.Int32)"
        );
        assert_eq!(managed.to_string(), other.to_string());
        assert_eq!(other.suffix(), "");
        let wrapped = other.with_suffix("*").with_suffix("[]&");
        assert_eq!(wrapped.suffix(), "[]&");
        assert_ne!(wrapped, other);
        assert_eq!(wrapped.with_suffix(""), other);
        assert!(Rc::ptr_eq(&wrapped.node, &other.node));
        let outer = TypeSignature::function_pointer(
            TypeRef::Named("A😀".into()),
            vec![TypeRef::Signature(wrapped)],
            true,
        );
        let text = "A😀(System.Int32(System.Int32, System.Int32)[]&)";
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
        let ty = TypeSignature::function_pointer(int(), vec![int()], true);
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
        let inner = TypeSignature::generic(
            "List".into(),
            vec![GenericArgument {
                ty: int(),
                assembly: "Core",
            }],
        )
        .with_suffix("[]");
        let generic = TypeSignature::generic(
            "Pair".into(),
            vec![
                GenericArgument {
                    ty: TypeRef::Signature(inner),
                    assembly: "Collections",
                },
                GenericArgument {
                    ty: TypeRef::Named(NamedType::from("!0:Owner").with_parameters("T😀".into())),
                    assembly: "Assembly, Version=1.0.0.0",
                },
            ],
        )
        .with_suffix("&");
        assert_eq!(generic.definition(), Some("Pair"));
        assert!(generic.return_type().is_none());
        assert!(generic.open());
        assert!(!generic.unmanaged());
        let display = "Pair[List[System.Int32][],T😀]&";
        let full = "Pair[[List[[System.Int32, Core]][], Collections],[!0:Owner, Assembly, Version=1.0.0.0]]&";
        assert_eq!(generic.to_string(), display);
        assert_eq!(generic.units(), display.encode_utf16().count());
        assert_eq!(generic.full_name(), full);
        assert_eq!(generic.full_name_units(), full.encode_utf16().count());
    }

    #[test]
    fn named_leaves_hide_assemblies_only_in_display_names() {
        let list = "System.Collections.Generic.List`1[[System.Int32, System.Private.CoreLib, Version=11.0.0.0, Culture=neutral, PublicKeyToken=7cec85d7bea7798e]]";
        let nested = format!("Pair`2[[{list}[], Lists],[X😀[,], Other]][]*");
        let leaf = TypeRef::Named(nested.clone().into());
        let pointer = TypeSignature::function_pointer(leaf.clone(), vec![], false);
        let display = "Pair`2[System.Collections.Generic.List`1[System.Int32][],X😀[,]][]*()";
        assert_eq!(pointer.return_type(), Some(&leaf));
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
                    .map(|ty| GenericArgument { ty, assembly: "A" })
                    .collect();
                ty = TypeRef::Signature(TypeSignature::generic("G".into(), args));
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
                        "G[[".repeat(10_000),
                        ", A]]".repeat(10_000)
                    )
                );
                assert_eq!(linear.full_name_units(), 80_012);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn structural_keys_and_type_array_elements() {
        let pointer = || {
            Value::TypeSignature(
                TypeSignature::function_pointer(int(), vec![], false).with_suffix("*"),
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
                ty = TypeRef::Signature(TypeSignature::function_pointer(ty, args, true));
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
                assert_eq!(a.with_suffix("[]").units(), usize::MAX);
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
