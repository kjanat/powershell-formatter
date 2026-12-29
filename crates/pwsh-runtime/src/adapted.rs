//! Heap state for adapted members. All outgoing edges are checked before
//! installation and visited by Session::trace, including the last item read.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Array,
    Chars,
    Runes,
    Hashtable,
    Ordered,
    List,
    ListRange,
    Strings,
}

#[derive(Clone, Debug)]
pub struct Enumerator {
    pub source: Value,
    pub kind: CursorKind,
    pub version: u64,
    pub start: usize,
    pub end: usize,
    pub next: usize,
    pub current: Option<Value>,
    pub finished: bool,
}

/// A PSReference retains the type at the time of capture even when the
/// variable subsequently changes type. An untyped constructor has no tag.
#[derive(Debug)]
pub struct Reference {
    pub value: Value,
    pub type_name: Option<Rc<str>>,
}

#[derive(Debug)]
pub struct SerializationInfo {
    pub object_type: Rc<str>,
    pub fields: Vec<(&'static str, Value)>,
}

impl Frame<'_> {
    pub fn string_collection_version(&self, h: Handle) -> Result<u64, Error> {
        Ok(self.session.slot(h)?.version)
    }
    pub fn reference(&mut self, value: Value) -> Result<Handle, Error> {
        self.typed_reference(value, None)
    }
    pub fn typed_reference(
        &mut self,
        value: Value,
        type_name: Option<Rc<str>>,
    ) -> Result<Handle, Error> {
        self.session.validate(&value)?;
        Ok(self.allocate(Object::Reference(Box::new(Reference { value, type_name }))))
    }
    pub fn set_reference(&mut self, h: Handle, value: Value) -> Result<(), Error> {
        self.session.validate(&value)?;
        let Object::Reference(slot) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        slot.value = value;
        Ok(())
    }
    pub fn enumerator(&mut self, state: Enumerator) -> Result<Handle, Error> {
        self.validate_cursor(&state)?;
        Ok(self.allocate(Object::Enumerator(Box::new(state))))
    }
    fn validate_cursor(&self, e: &Enumerator) -> Result<(), Error> {
        self.session.validate(&e.source)?;
        if let Some(v) = &e.current {
            self.session.validate(v)?;
        }
        if e.next < e.start
            || e.next > e.end
            || (e.current.is_some() && (e.next == e.start || e.finished))
        {
            return Err(Error::IndexOutOfBounds);
        }
        let length = match (&e.source, e.kind) {
            (Value::Null, CursorKind::Chars) if e.end == 0 => 0,
            (Value::String(s), CursorKind::Runes)
                if [e.start, e.next, e.end]
                    .into_iter()
                    .all(|i| s.is_char_boundary(i)) =>
            {
                s.len()
            }
            (Value::Utf16(s), CursorKind::Chars) => s.len(),
            (Value::Object(h), kind) => match (self.inspect(*h)?, kind) {
                (Object::Array(a), CursorKind::Array) => a.len(),
                (Object::Array(a), CursorKind::Chars) if a.has_type("Char[]") => a.len(),
                (Object::StringCollection(a), CursorKind::Strings) => a.len(),
                (Object::List(_) | Object::View(_), CursorKind::List | CursorKind::ListRange) => {
                    self.list_count(*h)?
                }
                (
                    Object::Dictionary(_) | Object::View(_),
                    CursorKind::Hashtable | CursorKind::Ordered,
                ) => {
                    let h = match self.inspect(*h)? {
                        Object::View(v) if v.kind != ViewKind::Entries => v.dictionary,
                        _ => *h,
                    };
                    let Object::Dictionary(d) = self.inspect(h)? else {
                        return Err(Error::InvalidElementType);
                    };
                    if (kind == CursorKind::Ordered) != (d.order() == Order::Ordered) {
                        return Err(Error::InvalidElementType);
                    }
                    d.entries().len()
                }
                _ => return Err(Error::InvalidElementType),
            },
            _ => return Err(Error::InvalidElementType),
        };
        if length < e.end {
            return Err(Error::IndexOutOfBounds);
        }
        Ok(())
    }
    pub fn update_enumerator(&mut self, h: Handle, state: Enumerator) -> Result<(), Error> {
        self.validate_cursor(&state)?;
        let Object::Enumerator(e) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        **e = state;
        Ok(())
    }
    pub fn serialization_info(&mut self, object_type: Rc<str>) -> Handle {
        self.allocate(Object::SerializationInfo(Box::new(SerializationInfo {
            object_type,
            fields: vec![],
        })))
    }
    pub fn set_serialization_fields(
        &mut self,
        h: Handle,
        fields: Vec<(&'static str, Value)>,
    ) -> Result<(), Error> {
        for (_, v) in &fields {
            self.session.validate(v)?
        }
        let Object::SerializationInfo(info) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        info.fields = fields;
        Ok(())
    }
}
