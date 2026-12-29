use crate::Error;
use crate::Frame;
use crate::Handle;
use crate::Object;
use crate::Value;
use std::ops::Deref;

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
    Typed(Box<TypedShape>),
}

#[derive(Debug)]
struct TypedShape {
    element: Box<str>,
    dimensions: Box<[usize]>,
}

impl Array {
    // CLR Array.MaxLength applies to each dimension even if another is zero.
    const MAX_LENGTH: usize = 0x7fff_ffc7;

    pub fn dimensions(&self) -> &[usize] {
        match &self.shape {
            Shape::Vector(dims) => dims,
            Shape::Typed(shape) => &shape.dimensions,
        }
    }

    /// The short CLR name, e.g. Int32 or Int32[].
    pub fn element_type(&self) -> &str {
        match &self.shape {
            Shape::Vector(_) => "Object",
            Shape::Typed(shape) => &shape.element,
        }
    }

    pub fn has_type(&self, name: &str) -> bool {
        split_array_type(name) == Some((self.element_type(), self.dimensions().len()))
    }

    /// CLR arrays are covariant in reference types. Casting String[] to
    /// Object[] preserves the original handle and its write constraint.
    /// The CLR also treats signed and unsigned integers of equal width as
    /// compatible array elements. Scalar writes still use the actual type.
    pub fn assignable_to(&self, name: &str) -> bool {
        let Some((mut expected, rank)) = split_array_type(name) else {
            return false;
        };
        if self.dimensions().len() != rank {
            return false;
        }
        let mut actual = self.element_type();
        while actual != expected {
            if expected == "Object" {
                return actual == "String" || actual.ends_with(']');
            }
            match (split_array_type(actual), split_array_type(expected)) {
                (Some((a, r)), Some((b, s))) if r == s => {
                    actual = a;
                    expected = b;
                }
                _ => {
                    return matches!(
                        (actual, expected),
                        ("Byte", "SByte")
                            | ("SByte", "Byte")
                            | ("Int16", "UInt16")
                            | ("UInt16", "Int16")
                            | ("Int32", "UInt32")
                            | ("UInt32", "Int32")
                            | ("Int64", "UInt64")
                            | ("UInt64", "Int64")
                    );
                }
            }
        }
        true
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

/// Remove the outermost array suffix, returning the element name and rank.
pub fn split_array_type(name: &str) -> Option<(&str, usize)> {
    let (element, commas) = name.strip_suffix(']')?.rsplit_once('[')?;
    (commas.len() < 32 && commas.bytes().all(|b| b == b',')).then_some((element, commas.len() + 1))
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
        let value = match name {
            "Object" | "String" => Self::Null,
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
            "Decimal" => Self::Decimal(crate::Decimal::new([0; 3], false, 0)?),
            _ => return None,
        };
        Some(if array { Self::Null } else { value })
    }
}

impl Frame<'_> {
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

    pub fn typed_array(
        &mut self,
        element: &str,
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
        if element == "Object" && dimensions.len() == 1 {
            return self.array(items);
        }
        Value::default_for(element).ok_or(Error::InvalidElementType)?;
        for value in &items {
            self.validate_element(element, value)?;
        }
        Ok(self.allocate(Object::Array(Array {
            shape: Shape::Typed(Box::new(TypedShape {
                element: element.into(),
                dimensions: dimensions.into_boxed_slice(),
            })),
            items: items.into_boxed_slice(),
        })))
    }

    pub(super) fn validate_element(&self, element: &str, value: &Value) -> Result<(), Error> {
        self.session.validate(value)?;
        let valid = element == "Object"
            || match value {
                Value::Null => element == "String" || element.ends_with(']'),
                Value::Object(h) => {
                    matches!(self.inspect(*h)?, Object::Array(a) if a.assignable_to(element))
                }
                _ => value.scalar_type() == Some(element),
            };
        valid.then_some(()).ok_or(Error::InvalidElementType)
    }
}
