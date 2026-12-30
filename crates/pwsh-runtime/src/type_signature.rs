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

#[derive(PartialEq, Eq, Hash)]
enum Kind {
    FunctionPointer {
        unmanaged: bool,
    },
    Generic {
        assembly_names: Vec<&'static str>,
        open: bool,
    },
}

struct Node {
    result: Value,
    parameters: Vec<Value>,
    kind: Kind,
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
            usage.add_items::<Value>(sig.node.parameters.capacity());
            if let Kind::Generic { assembly_names, .. } = &sig.node.kind {
                usage.add_items::<&str>(assembly_names.capacity());
            }
            for child in std::iter::once(sig.result()).chain(sig.parameters()) {
                match child {
                    Value::TypeSignature(nested) => pending.push(nested),
                    Value::Type(name) => {
                        usage.unique(name);
                    }
                    _ => unreachable!("validated type operand"),
                }
            }
        }
    }

    /// Construct a function pointer from named types or other signatures.
    pub fn function_pointer(
        result: Value,
        parameters: Vec<Value>,
        unmanaged: bool,
    ) -> Option<Self> {
        Self::build(result, parameters, Kind::FunctionPointer { unmanaged })
    }

    /// Construct a generic type with the assembly of each type argument.
    pub fn generic(
        definition: Rc<str>,
        parameters: Vec<Value>,
        assembly_names: Vec<&'static str>,
        open: bool,
    ) -> Option<Self> {
        if parameters.len() != assembly_names.len() {
            return None;
        }
        Self::build(
            Value::Type(definition),
            parameters,
            Kind::Generic {
                assembly_names,
                open,
            },
        )
    }

    fn build(result: Value, parameters: Vec<Value>, kind: Kind) -> Option<Self> {
        let mut hash = DefaultHasher::new();
        kind.hash(&mut hash);
        parameters.len().hash(&mut hash);
        // Both forms have two delimiters. Only the function pointer
        // inserts a space after the comma between adjacent arguments.
        let separators = parameters.len().saturating_sub(1);
        let mut units = 2usize.saturating_add(separators);
        let mut full_name_units = units;
        match &kind {
            Kind::FunctionPointer { .. } => {
                units = units.saturating_add(separators);
                full_name_units = units;
            }
            Kind::Generic { assembly_names, .. } => {
                for name in assembly_names {
                    // Each full argument is wrapped as "[type, assembly]".
                    full_name_units = full_name_units
                        .saturating_add(4)
                        .saturating_add(name.encode_utf16().count());
                }
            }
        }
        for ty in std::iter::once(&result).chain(&parameters) {
            mem::discriminant(ty).hash(&mut hash);
            let (display, full) = match ty {
                Value::Type(name) => {
                    name.hash(&mut hash);
                    let full = name.encode_utf16().count();
                    let display = if name.contains("[[") {
                        display_parts(name)
                            .map(|part| part.encode_utf16().count())
                            .sum()
                    } else {
                        full
                    };
                    (display, full)
                }
                Value::TypeSignature(signature) => {
                    signature.hash(&mut hash);
                    (signature.units(), signature.full_name_units())
                }
                _ => return None,
            };
            units = units.saturating_add(display);
            full_name_units = full_name_units.saturating_add(full);
        }
        Some(Self {
            node: Rc::new(Node {
                result,
                parameters,
                kind,
                units,
                full_name_units,
                hash: hash.finish(),
            }),
            suffix: None,
        })
    }

    /// The generic definition, or None for a function pointer.
    pub fn definition(&self) -> Option<&str> {
        match (&self.node.kind, self.result()) {
            (Kind::Generic { .. }, Value::Type(name)) => Some(name),
            _ => None,
        }
    }

    pub fn open(&self) -> bool {
        matches!(self.node.kind, Kind::Generic { open: true, .. })
    }

    /// The return type of a function pointer, or the generic definition.
    pub fn result(&self) -> &Value {
        &self.node.result
    }

    pub fn parameters(&self) -> &[Value] {
        &self.node.parameters
    }

    pub fn unmanaged(&self) -> bool {
        matches!(self.node.kind, Kind::FunctionPointer { unmanaged: true })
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
            if a.node.kind != b.node.kind {
                return false;
            }
            let result = std::iter::once((a.result(), b.result()));
            for pair in result.chain(a.parameters().iter().zip(b.parameters())) {
                match pair {
                    (Value::Type(x), Value::Type(y)) if x == y => {}
                    (Value::TypeSignature(x), Value::TypeSignature(y)) => pending.push((x, y)),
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
        fn ty(value: &Value) -> Part<'_> {
            match value {
                Value::Type(name) => Part::Name(name),
                Value::TypeSignature(signature) => Part::Signature(signature),
                _ => unreachable!("validated signature type"),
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
                    let (left, right, separator, assemblies) = match &signature.node.kind {
                        Kind::FunctionPointer { .. } => ("(", ")", ", ", None),
                        Kind::Generic { assembly_names, .. } => {
                            ("[", "]", ",", full.then_some(assembly_names))
                        }
                    };
                    work.push(Part::Text(signature.suffix()));
                    work.push(Part::Text(right));
                    for (i, parameter) in signature.parameters().iter().enumerate().rev() {
                        if let Some(names) = assemblies {
                            work.push(Part::Text("]"));
                            work.push(Part::Text(names[i]));
                            work.push(Part::Text(", "));
                            work.push(ty(parameter));
                            work.push(Part::Text("["));
                        } else {
                            work.push(ty(parameter));
                        }
                        if i != 0 {
                            work.push(Part::Text(separator));
                        }
                    }
                    work.push(Part::Text(left));
                    work.push(ty(signature.result()));
                }
            }
        }
        Ok(())
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // Detach each uniquely owned child before dropping it. Shared
        // children are visited only when their final reference is released.
        let mut pending = mem::take(&mut self.parameters);
        if matches!(self.result, Value::TypeSignature(_)) {
            pending.push(mem::replace(&mut self.result, Value::Null));
        }
        while let Some(value) = pending.pop() {
            if let Value::TypeSignature(ty) = value
                && let Some(mut child) = Rc::into_inner(ty.node)
            {
                pending.append(&mut child.parameters);
                pending.push(mem::replace(&mut child.result, Value::Null));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Object;
    use crate::Order;
    use crate::Session;

    fn int() -> Value {
        Value::Type("System.Int32".into())
    }

    #[test]
    fn signatures_accept_only_types_and_display_nested_modifiers() {
        assert!(TypeSignature::function_pointer(Value::Null, vec![], false).is_none());
        assert!(TypeSignature::function_pointer(int(), vec![Value::Int32(1)], true).is_none());
        let managed = TypeSignature::function_pointer(int(), vec![int(), int()], false).unwrap();
        let other = TypeSignature::function_pointer(int(), vec![int(), int()], true).unwrap();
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
            Value::Type("A😀".into()),
            vec![Value::TypeSignature(wrapped)],
            true,
        )
        .unwrap();
        let text = "A😀(System.Int32(System.Int32, System.Int32)[]&)";
        assert_eq!(outer.to_string(), text);
        assert_eq!(outer.units(), text.encode_utf16().count());
    }

    #[test]
    fn full_names_qualify_each_generic_argument_including_nested_types() {
        let inner = TypeSignature::generic("List".into(), vec![int()], vec!["Core"], false)
            .unwrap()
            .with_suffix("[]");
        let generic = TypeSignature::generic(
            "Pair".into(),
            vec![Value::TypeSignature(inner), Value::Type("T😀".into())],
            vec!["Collections", "Assembly, Version=1.0.0.0"],
            true,
        )
        .unwrap()
        .with_suffix("&");
        assert_eq!(generic.definition(), Some("Pair"));
        assert_eq!(generic.result(), &Value::Type("Pair".into()));
        assert!(generic.open());
        assert!(!generic.unmanaged());
        let display = "Pair[List[System.Int32][],T😀]&";
        let full =
            "Pair[[List[[System.Int32, Core]][], Collections],[T😀, Assembly, Version=1.0.0.0]]&";
        assert_eq!(generic.to_string(), display);
        assert_eq!(generic.units(), display.encode_utf16().count());
        assert_eq!(generic.full_name(), full);
        assert_eq!(generic.full_name_units(), full.encode_utf16().count());
        assert!(TypeSignature::generic("T".into(), vec![int()], vec![], false).is_none());
        assert!(
            TypeSignature::generic("T".into(), vec![Value::Null], vec!["Core"], false).is_none()
        );
    }

    #[test]
    fn named_leaves_hide_assemblies_only_in_display_names() {
        let list = "System.Collections.Generic.List`1[[System.Int32, System.Private.CoreLib, Version=11.0.0.0, Culture=neutral, PublicKeyToken=7cec85d7bea7798e]]";
        let nested = format!("Pair`2[[{list}[], Lists],[X😀[,], Other]][]*");
        let leaf = Value::Type(nested.clone().into());
        let pointer = TypeSignature::function_pointer(leaf.clone(), vec![], false).unwrap();
        let display = "Pair`2[System.Collections.Generic.List`1[System.Int32][],X😀[,]][]*()";
        assert_eq!(pointer.result(), &leaf);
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
                let names = vec!["A"; args.len()];
                ty = Value::TypeSignature(
                    TypeSignature::generic("G".into(), args, names, false).unwrap(),
                );
            }
            let Value::TypeSignature(generic) = ty else {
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
                TypeSignature::function_pointer(int(), vec![], false)
                    .unwrap()
                    .with_suffix("*"),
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
                ty = Value::TypeSignature(TypeSignature::function_pointer(ty, args, true).unwrap());
            }
            let Value::TypeSignature(pointer) = ty else {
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
