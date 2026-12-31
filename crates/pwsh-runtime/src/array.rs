use crate::Error;
use crate::Frame;
use crate::Handle;
use crate::Object;
use crate::TypeModifier;
use crate::TypeRef;
use crate::TypeSignature;
use crate::Value;
use std::ops::Deref;
use std::rc::Rc;

/// A zero-based CLR array. Rectangular arrays store their values in row-major
/// order. Jagged arrays store handles to independently allocated inner arrays.
#[derive(Debug)]
pub struct Array {
    pub(super) items: Box<[Value]>,
    shape: Shape,
}

#[derive(Debug)]
enum Shape {
    // Keep the common Object[] case free of additional allocations.
    Vector([usize; 1]),
    Sequence(MetadataSequence, [usize; 1]),
    Typed(Box<TypedShape>),
    Signature(Box<SignatureVector>),
}

#[derive(Debug)]
struct SignatureVector {
    element: SignatureElement,
    dimensions: [usize; 1],
}

/// The reflection catalogue determines whether an array can store null
/// and whether its elements participate in reference covariance.
///
/// ```compile_fail,E0616
/// use pwsh_runtime::{SignatureElement, TypeSignature};
/// fn replace(slot: &mut SignatureElement, invalid: TypeSignature) {
///     slot.element = invalid;
/// }
/// ```
#[derive(Clone, Debug)]
pub struct SignatureElement {
    element: TypeSignature,
    // Apply the engine's catalogue rules on each store, including writes
    // through aliases and clones. This captures no session.
    assignable: fn(&Frame<'_>, &Value, &TypeSignature) -> bool,
}

impl SignatureElement {
    /// Construct a closed array element. The caller supplies its assignment
    /// rules. The signature itself determines covariance and nullability.
    pub fn new(
        element: TypeSignature,
        assignable: fn(&Frame<'_>, &Value, &TypeSignature) -> bool,
    ) -> Result<Self, Error> {
        if element.open() || !element.can_be_array_element() {
            return Err(Error::InvalidElementType);
        }
        Ok(Self {
            element,
            assignable,
        })
    }
    pub fn signature(&self) -> &TypeSignature {
        &self.element
    }
    fn is_reference(&self) -> bool {
        match self.element.modifiers().last() {
            Some(m) => m.array_rank().is_some(),
            None => self
                .element
                .definition_id()
                .is_some_and(|id| !id.is_value_type()),
        }
    }
    pub fn accepts_null(&self) -> bool {
        self.is_reference()
            || self.element.modifiers().is_empty()
                && self.element.definition_id() == Some(crate::DefinitionId::NULLABLE)
    }
}

/// A read-only reflection result. Sequences reuse the same contiguous
/// storage and tracing as arrays without claiming CLR array identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetadataSequence {
    DeclaredNestedTypes,
    DeclaredMethods,
    CustomAttributes,
}

impl MetadataSequence {
    fn element(self) -> &'static str {
        match self {
            Self::DeclaredNestedTypes => "Reflection.TypeInfo",
            Self::DeclaredMethods => "Reflection.MethodInfo",
            Self::CustomAttributes => "Reflection.CustomAttributeData",
        }
    }
}

/// A validated, short CLR element name. Jagged array layers retain prefixes
/// of one spelling. The end offset can only fall between array modifiers.
///
/// ```compile_fail,E0616
/// use pwsh_runtime::NamedElement;
/// fn truncate(slot: &mut NamedElement) { slot.end = 1; }
/// ```
#[derive(Clone)]
pub struct NamedElement {
    text: Rc<str>,
    end: usize,
}

impl std::fmt::Debug for NamedElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

impl NamedElement {
    pub fn new(name: &str) -> Result<Self, Error> {
        Value::default_for(name).ok_or(Error::InvalidElementType)?;
        Ok(Self {
            text: name.into(),
            end: name.len(),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text[..self.end]
    }

    /// Peel one array modifier, preserving its element type and rank.
    /// A scalar has no child, regardless of the shared backing name.
    pub fn peel(&self) -> Option<(Self, usize)> {
        let (element, rank) = split_array_type(self.as_str())?;
        Some((
            Self {
                text: self.text.clone(),
                end: element.len(),
            },
            rank,
        ))
    }

    /// Charge all arrays at this layer and share the backing allocation
    /// with any other layers charged to this census.
    pub fn project_arrays(
        &self,
        usage: &mut crate::HeapUsage,
        rank: usize,
        len: usize,
        count: usize,
    ) {
        if count == 0 {
            return;
        }
        let name = self.as_str();
        usage.add_bytes(count.saturating_mul(Array::storage_bytes(name, rank, len)));
        if rank != 1 || name != "Object" {
            usage.unique(&self.text);
        }
    }
}

#[derive(Debug)]
struct TypedShape {
    element: NamedElement,
    dimensions: Box<[usize]>,
}

// Use the same CLR inheritance rules for storing an individual reflected
// member and assigning an array of members to a covariant slot.
fn reference_base(name: &str) -> Option<&'static str> {
    Some(match name {
        "Reflection.RuntimeMethodInfo" => "Reflection.MethodInfo",
        "Reflection.RuntimeConstructorInfo" => "Reflection.ConstructorInfo",
        "Reflection.RuntimePropertyInfo" => "Reflection.PropertyInfo",
        "Reflection.RuntimeEventInfo" => "Reflection.EventInfo",
        "Reflection.MdFieldInfo" | "Reflection.RtFieldInfo" => "Reflection.FieldInfo",
        "Reflection.RuntimeCustomAttributeData" => "Reflection.CustomAttributeData",
        "Reflection.RuntimeParameterInfo" => "Reflection.ParameterInfo",
        "Reflection.TypeInfo" => "Type",
        "Reflection.MethodInfo" | "Reflection.ConstructorInfo" => "Reflection.MethodBase",
        "Type"
        | "Reflection.MethodBase"
        | "Reflection.PropertyInfo"
        | "Reflection.EventInfo"
        | "Reflection.FieldInfo" => "Reflection.MemberInfo",
        "String"
        | "Globalization.Calendar"
        | "Reflection.MemberInfo"
        | "Reflection.CustomAttributeData"
        | "Reflection.ParameterInfo"
        | "Attribute" => "Object",
        name if name.ends_with("Attribute") => "Attribute",
        name if name.ends_with(']') => "Object",
        _ => return None,
    })
}

fn reference_element(name: &str) -> bool {
    // A reflected instance can imply an Attribute base, but a suffix
    // alone does not establish that a requested element type exists.
    (!name.ends_with("Attribute") && reference_base(name).is_some())
        || crate::TypeId::find(name).is_some_and(|id| {
            !id.is_value_type()
                && !id.is_generic_definition()
                && id.name().strip_prefix("System.") == Some(name)
        })
}

fn reference_assignable(mut actual: &str, expected: &str) -> bool {
    while actual != expected {
        if let Some(id) = crate::TypeId::find(actual)
            && (id
                .interfaces()
                .iter()
                .any(|name| name.strip_prefix("System.") == Some(expected))
                || (expected == "ValueType" && id.is_value_type())
                || (expected == "Enum" && crate::enums::EnumKind::resolve(actual).is_some()))
        {
            return true;
        }
        let Some(parent) = reference_base(actual) else {
            return false;
        };
        actual = parent;
    }
    true
}

impl Array {
    /// CLR Array.MaxLength also applies to each dimension when another is zero.
    pub const MAX_LENGTH: usize = 0x7fff_ffc7;

    /// Project the occupied slot, element buffer and shape of a CLR array.
    /// The caller charges any independently allocated element payloads.
    pub fn allocation_bytes(element: &str, rank: usize, len: usize) -> usize {
        let mut bytes = Self::storage_bytes(element, rank, len);
        if rank != 1 || element != "Object" {
            // Standalone array with its own Rc<str> name.
            bytes = bytes
                .saturating_add(size_of::<usize>() * 2)
                .saturating_add(element.len());
        }
        bytes
    }

    fn storage_bytes(element: &str, rank: usize, len: usize) -> usize {
        let mut bytes =
            crate::Session::slot_bytes().saturating_add(len.saturating_mul(size_of::<Value>()));
        if rank != 1 || element != "Object" {
            bytes = bytes
                .saturating_add(size_of::<TypedShape>())
                .saturating_add(rank.saturating_mul(size_of::<usize>()));
        }
        bytes
    }

    /// Vector storage, excluding the separately shared element signature.
    pub fn signature_allocation_bytes(len: usize) -> usize {
        Self::allocation_bytes("Object", 1, len).saturating_add(size_of::<SignatureVector>())
    }

    pub(super) fn account(&self, usage: &mut crate::HeapUsage) {
        usage.boxed(self.items.as_ref());
        usage.values(&self.items);
        if let Shape::Typed(shape) = &self.shape {
            usage.boxed(shape.as_ref());
            usage.unique(&shape.element.text);
            usage.boxed(shape.dimensions.as_ref());
        } else if let Shape::Signature(shape) = &self.shape {
            usage.boxed(shape.as_ref());
            shape.element.signature().account(usage);
        }
    }

    pub fn dimensions(&self) -> &[usize] {
        match &self.shape {
            Shape::Vector(dims) | Shape::Sequence(_, dims) => dims,
            Shape::Typed(shape) => &shape.dimensions,
            Shape::Signature(shape) => &shape.dimensions,
        }
    }

    /// The short CLR name, e.g. Int32 or Int32[]. For shared elements this
    /// reports the definition. Use [Self::element_signature] for identity.
    pub fn element_type(&self) -> &str {
        match &self.shape {
            Shape::Vector(_) => "Object",
            Shape::Sequence(kind, _) => kind.element(),
            Shape::Typed(shape) => shape.element.as_str(),
            Shape::Signature(shape) => {
                let sig = shape.element.signature();
                let name = sig.definition().unwrap_or_else(|| sig.suffix());
                name.strip_prefix("System.").unwrap_or(name)
            }
        }
    }

    /// Complete CLR element identity, including closed generic arguments
    /// and jagged array modifiers. Keeps signature graphs shared.
    pub fn element_type_ref(&self) -> TypeRef {
        match self.element_signature() {
            Some(element) => TypeRef::Signature(element.signature().clone()),
            None => TypeRef::from(format!("System.{}", self.element_type())),
        }
    }

    pub fn element_signature(&self) -> Option<&SignatureElement> {
        match &self.shape {
            Shape::Signature(shape) => Some(&shape.element),
            _ => None,
        }
    }

    pub fn type_signature(&self) -> Option<TypeSignature> {
        let element = self.element_signature()?.signature();
        element.with_modifier(TypeModifier::Vector)
    }

    /// CLR array identity for reflection and checked stores. Sequences
    /// share array storage, but have their own non-array runtime types.
    pub fn runtime_type(&self) -> Option<TypeRef> {
        match &self.shape {
            Shape::Sequence(..) => None,
            Shape::Signature(_) => self.type_signature().map(TypeRef::Signature),
            Shape::Typed(_) | Shape::Vector(_) => Some(TypeRef::from(format!(
                "System.{}[{}]",
                self.element_type(),
                ",".repeat(self.dimensions().len() - 1)
            ))),
        }
    }

    pub fn sequence(&self) -> Option<MetadataSequence> {
        match self.shape {
            Shape::Sequence(kind, _) => Some(kind),
            _ => None,
        }
    }

    pub fn has_type(&self, name: &str) -> bool {
        self.sequence().is_none()
            && self.element_signature().is_none()
            && split_array_type(name) == Some((self.element_type(), self.dimensions().len()))
    }

    /// CLR element types with identical storage for array casts. Names use
    /// the short form supplied by `element_type`, without the System prefix.
    pub fn same_storage(actual: &str, expected: &str) -> bool {
        actual == expected
            || matches!(
                (actual, expected),
                ("Byte", "SByte")
                    | ("SByte", "Byte")
                    | ("Int16", "UInt16")
                    | ("UInt16", "Int16")
                    | ("Int32", "UInt32")
                    | ("UInt32", "Int32")
                    | ("Int64", "UInt64")
                    | ("UInt64", "Int64")
            )
    }

    /// CLR arrays are covariant in reference types. Casting String[] to
    /// Object[] preserves the original handle and its write constraint.
    /// The CLR also treats signed and unsigned integers of equal width as
    /// compatible array elements. Scalar writes still use the actual type.
    pub fn assignable_to(&self, name: &str) -> bool {
        let Some((mut expected, rank)) = split_array_type(name) else {
            return false;
        };
        if self.sequence().is_some() || self.dimensions().len() != rank {
            return false;
        }
        if let Shape::Signature(shape) = &self.shape {
            let sig = shape.element.signature();
            for modifier in sig.modifiers().as_slice().iter().rev() {
                let Some(rank) = modifier.array_rank() else {
                    return false;
                };
                if expected == "Object" || reference_assignable("Array", expected) {
                    return true;
                }
                let Some((inner, target_rank)) = split_array_type(expected) else {
                    return false;
                };
                if rank.get() != target_rank
                    || (target_rank == 1 && *modifier != TypeModifier::Vector)
                {
                    return false;
                }
                expected = inner;
            }
            return sig.definition_id().is_some_and(|id| {
                !id.is_value_type()
                    && (expected == "Object"
                        || id
                            .type_id()
                            .interfaces()
                            .iter()
                            .any(|name| name.strip_prefix("System.") == Some(expected)))
            });
        }
        let mut actual = self.element_type();
        // Consecutive layers of a single conversion share the same spelling.
        // Match their slices in constant time, including the prefix length.
        if std::ptr::eq(actual, expected) || actual == expected {
            return true;
        }
        // Removing the same rank suffix from two different names cannot
        // make them equal. Compare only the ranks until we reach the bases.
        loop {
            if expected == "Object" {
                return reference_element(actual);
            }
            match (split_array_type(actual), split_array_type(expected)) {
                (Some((a, r)), Some((b, s))) if r == s => {
                    actual = a;
                    expected = b;
                }
                (Some(_), None) => return reference_assignable("Array", expected),
                _ => {
                    return Self::same_storage(actual, expected)
                        || (reference_element(actual) && reference_assignable(actual, expected));
                }
            }
        }
    }

    /// Resolve negative indices from the end of each dimension.
    pub fn offset(&self, indices: &[i32]) -> Option<usize> {
        if self.dimensions().len() != indices.len() {
            return None;
        }
        let mut offset = 0usize;
        for (&length, &index) in self.dimensions().iter().zip(indices) {
            let index = if index < 0 {
                length.checked_sub(index.unsigned_abs() as usize)?
            } else {
                index as usize
            };
            if index >= length {
                return None;
            }
            offset = offset * length + index;
        }
        Some(offset)
    }
}

impl Deref for Array {
    type Target = [Value];

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl<'a> IntoIterator for &'a Array {
    type Item = &'a Value;
    type IntoIter = std::slice::Iter<'a, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Remove the outermost PowerShell array suffix. Script literals allow
/// vectors and rectangular arrays. A CLR `[*]` requires reflection.
pub fn split_array_type(name: &str) -> Option<(&str, usize)> {
    let (element, modifier) = TypeModifier::split_last(name)?;
    match modifier {
        TypeModifier::Vector => Some((element, 1)),
        TypeModifier::Array(rank) if rank.get() > 1 => Some((element, rank.get())),
        _ => None,
    }
}

impl Value {
    pub fn scalar_type(&self) -> Option<&'static str> {
        Some(match self {
            Self::Boolean(_) => "Boolean",
            Self::Byte(_) => "Byte",
            Self::Char(_) => "Char",
            Self::SByte(_) => "SByte",
            Self::Int16(_) => "Int16",
            Self::UInt16(_) => "UInt16",
            Self::Int32(_) => "Int32",
            Self::UInt32(_) => "UInt32",
            Self::Int64(_) => "Int64",
            Self::UInt64(_) => "UInt64",
            Self::Single(_) => "Single",
            Self::Double(_) => "Double",
            Self::BigInteger(_) => "Numerics.BigInteger",
            Self::Decimal(_) => "Decimal",
            Self::String(_) | Self::Utf16(_) => "String",
            _ => return None,
        })
    }

    /// Default contents of an array slot, given its CLR element name.
    pub fn default_for(mut name: &str) -> Option<Self> {
        let array = name.ends_with(']');
        while let Some((element, _)) = split_array_type(name) {
            name = element;
        }
        // An unmatched or out-of-range suffix must not make an invalid
        // element look like a nullable array. Closed generics use SignatureElement.
        if name.contains(['[', ']']) {
            return None;
        }
        let value = match name {
            "Object" => Self::Null,
            name if reference_element(name) => Self::Null,
            "Text.NormalizationForm" => {
                Self::Enum(crate::EnumValue::UninitializedNormalizationForm)
            }
            "Boolean" => Self::Boolean(false),
            "Byte" => Self::Byte(0),
            "SByte" => Self::SByte(0),
            "Char" => Self::Char(0),
            "Int16" => Self::Int16(0),
            "UInt16" => Self::UInt16(0),
            "Int32" => Self::Int32(0),
            "UInt32" => Self::UInt32(0),
            "Int64" => Self::Int64(0),
            "UInt64" => Self::UInt64(0),
            "Single" => Self::Single(0.0),
            "Double" => Self::Double(0.0),
            "Numerics.BigInteger" => Self::BigInteger(Default::default()),
            "Decimal" => Self::Decimal(crate::Decimal::new([0; 3], false, 0)?),
            _ => Self::Enum(crate::enums::EnumKind::resolve(name)?.from_bits(0).ok()?),
        };
        Some(if array { Self::Null } else { value })
    }
}

impl Frame<'_> {
    /// Create a vector without expanding its element type into a CLR name.
    pub fn signature_array(
        &mut self,
        element: SignatureElement,
        items: Vec<Value>,
    ) -> Result<Handle, Error> {
        if items.len() > Array::MAX_LENGTH {
            return Err(Error::InvalidArrayShape);
        }
        let array = Array {
            shape: Shape::Signature(Box::new(SignatureVector {
                element,
                dimensions: [items.len()],
            })),
            items: items.into_boxed_slice(),
        };
        for value in &array {
            self.validate_array_item(&array, value)?;
        }
        Ok(self.allocate(Object::Array(array)))
    }

    pub(super) fn validate_array_item(&self, array: &Array, value: &Value) -> Result<(), Error> {
        let Shape::Signature(shape) = &array.shape else {
            return self.validate_element(array.element_type(), value);
        };
        self.session.validate(value)?;
        let valid = if *value == Value::Null {
            shape.element.accepts_null()
        } else {
            (shape.element.assignable)(self, value, shape.element.signature())
        };
        valid.then_some(()).ok_or(Error::InvalidElementType)
    }

    pub fn array(&mut self, items: Vec<Value>) -> Result<Handle, Error> {
        if items.len() > Array::MAX_LENGTH {
            return Err(Error::InvalidArrayShape);
        }
        for value in &items {
            self.session.validate(value)?;
        }
        Ok(self.allocate(Object::Array(Array {
            shape: Shape::Vector([items.len()]),
            items: items.into_boxed_slice(),
        })))
    }

    pub fn metadata_sequence(
        &mut self,
        kind: MetadataSequence,
        items: Vec<Value>,
    ) -> Result<Handle, Error> {
        for item in &items {
            self.validate_element(kind.element(), item)?;
        }
        Ok(self.allocate(Object::Array(Array {
            shape: Shape::Sequence(kind, [items.len()]),
            items: items.into_boxed_slice(),
        })))
    }

    pub fn typed_array(
        &mut self,
        element: &str,
        dimensions: Vec<usize>,
        items: Vec<Value>,
    ) -> Result<Handle, Error> {
        if element == "Object" && dimensions.as_slice() == [items.len()] {
            return self.array(items);
        }
        self.named_array(NamedElement::new(element)?, dimensions, items)
    }

    /// Create an array whose element name can be shared across layers.
    pub fn named_array(
        &mut self,
        element: NamedElement,
        dimensions: Vec<usize>,
        items: Vec<Value>,
    ) -> Result<Handle, Error> {
        if !(1..=32).contains(&dimensions.len())
            || items.len() > Array::MAX_LENGTH
            || dimensions.iter().any(|&n| n > Array::MAX_LENGTH)
            || dimensions
                .iter()
                .copied()
                .try_fold(1usize, usize::checked_mul)
                != Some(items.len())
        {
            return Err(Error::InvalidArrayShape);
        }
        if element.as_str() == "Object" && dimensions.len() == 1 {
            return self.array(items);
        }
        for value in &items {
            self.validate_element(element.as_str(), value)?;
        }
        Ok(self.allocate(Object::Array(Array {
            shape: Shape::Typed(Box::new(TypedShape {
                element,
                dimensions: dimensions.into_boxed_slice(),
            })),
            items: items.into_boxed_slice(),
        })))
    }

    /// Check a named array slot using the same rules as construction and replacement.
    pub fn validate_element(&self, element: &str, value: &Value) -> Result<(), Error> {
        self.session.validate(value)?;
        let valid = element == "Object"
            || match value {
                Value::CultureComponent(c) => {
                    element == "Globalization.Calendar" && c.type_name.ends_with("Calendar")
                }
                Value::Null => reference_element(element),
                Value::Type(_) | Value::TypeSignature(_) => {
                    reference_assignable("Reflection.TypeInfo", element)
                }
                Value::Enum(v) => v
                    .type_name()
                    .strip_prefix("System.")
                    .is_some_and(|actual| reference_assignable(actual, element)),
                Value::Metadata(m) => m
                    .type_name
                    .strip_prefix("System.")
                    .is_some_and(|actual| reference_assignable(actual, element)),
                Value::Object(h) => {
                    matches!(self.inspect(*h)?, Object::Array(a) if a.assignable_to(element) || (a.sequence().is_none() && reference_assignable("Array",element)))
                }
                _ => value
                    .scalar_type()
                    .is_some_and(|actual| reference_assignable(actual, element)),
            };
        valid.then_some(()).ok_or(Error::InvalidElementType)
    }
}
