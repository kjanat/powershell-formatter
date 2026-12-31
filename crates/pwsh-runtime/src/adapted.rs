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
    pub(super) target: ReferenceTarget,
    pub type_name: Option<Rc<str>>,
}

/// PowerShell writes through PSVariable and optimized function slots
/// differently when the new value is a boxed value type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariableKind {
    Session,
    Local,
}

#[derive(Debug)]
pub(super) enum ReferenceTarget {
    Cell(Value),
    Alias { cell: Handle, kind: VariableKind },
}

impl Session {
    fn reference_cell(&self, h: Handle) -> Result<Handle, Error> {
        let Object::Reference(r) = self.inspect(h)? else {
            return Err(Error::InvalidElementType);
        };
        Ok(match r.target {
            ReferenceTarget::Cell(_) => h,
            ReferenceTarget::Alias { cell, .. } => cell,
        })
    }

    /// Read the shared variable, preserving the identity of any reference stored in it.
    pub fn reference_value(&self, h: Handle) -> Result<&Value, Error> {
        let Object::Reference(cell) = self.inspect(self.reference_cell(h)?)? else {
            unreachable!("aliases always target a cell")
        };
        let ReferenceTarget::Cell(value) = &cell.target else {
            unreachable!("aliases are flattened at capture")
        };
        Ok(value)
    }
}

/// A snapshot of a StreamingContext's object argument. Inline values do not
/// have an address, so the first capture records the variable's unique
/// generation and write version. The identity is not an edge to the cell.
#[derive(Debug)]
pub struct StreamingContext {
    pub state: enums::StreamingContextStates,
    pub payload: Value,
    pub(crate) origin: Option<(u64, u64)>,
}

#[derive(Debug)]
pub struct SerializationInfo {
    pub object_type: TypeRef,
    pub fields: Rc<Vec<SerializationField>>,
    positions: std::collections::HashMap<ClrString, usize>,
    pub assembly: Option<ClrString>,
    pub full_name: Option<ClrString>,
}

impl SerializationField {
    pub(super) fn account(&self, usage: &mut HeapUsage) {
        usage.clr(&self.name);
        self.declared.account(usage);
        usage.value(&self.value);
    }
}

fn account_fields(usage: &mut HeapUsage, fields: &Rc<Vec<SerializationField>>) {
    if usage.unique(fields) {
        usage.add_items::<SerializationField>(fields.capacity());
        for field in fields.iter() {
            field.account(usage);
        }
    }
}

impl SerializationInfo {
    pub(super) fn account(&self, usage: &mut HeapUsage) {
        self.object_type.account(usage);
        account_fields(usage, &self.fields);
        usage.add_items::<(ClrString, usize)>(self.positions.capacity());
        for name in self.positions.keys() {
            usage.clr(name);
        }
        for text in [&self.assembly, &self.full_name].into_iter().flatten() {
            usage.clr(text);
        }
    }

    /// Additional storage needed for a new field. A cursor can retain the
    /// previous field vector, forcing copy-on-write even with spare capacity.
    pub fn field_growth_bytes(&self) -> usize {
        let required = self.fields.len().saturating_add(1);
        let mut bytes = if Rc::strong_count(&self.fields) > 1 {
            let capacity =
                HeapUsage::grown_capacity::<SerializationField>(self.fields.len(), required);
            size_of::<[usize; 2]>()
                .saturating_add(size_of::<Vec<SerializationField>>())
                .saturating_add(capacity.saturating_mul(size_of::<SerializationField>()))
        } else {
            HeapUsage::vec_growth::<SerializationField>(self.fields.capacity(), required)
        };
        // SerializationInfo only appends entries. Its index grows from
        // three to seven usable buckets, then doubles at each expansion.
        let old_capacity = self.positions.capacity();
        if required > old_capacity {
            let next = match old_capacity {
                0 => 3,
                3 => 7,
                _ => old_capacity.saturating_mul(2),
            };
            bytes = bytes.saturating_add(
                (next - old_capacity).saturating_mul(size_of::<(ClrString, usize)>()),
            );
        }
        bytes
    }

    pub fn field(&self, name: &ClrString) -> Option<&SerializationField> {
        self.positions.get(name).map(|&i| &self.fields[i])
    }
}

#[derive(Clone, Debug)]
pub struct SerializationField {
    pub name: ClrString,
    pub value: Value,
    pub declared: TypeRef,
}

#[derive(Debug)]
pub struct FieldCursor {
    fields: Rc<Vec<SerializationField>>,
    position: usize,
}

impl FieldCursor {
    pub(super) fn account(&self, usage: &mut HeapUsage) {
        account_fields(usage, &self.fields);
    }

    pub fn has_next(&self) -> bool {
        self.position < self.fields.len()
    }

    pub fn current(&self) -> Option<&SerializationField> {
        self.fields.get(self.position.checked_sub(1)?)
    }
    pub(super) fn values(&self) -> impl Iterator<Item = &Value> {
        self.fields.iter().map(|field| &field.value)
    }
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
        Ok(self.allocate(Object::Reference(Box::new(Reference {
            target: ReferenceTarget::Cell(value),
            type_name,
        }))))
    }
    /// Extra storage for a boxed copy. Both fields share their payloads.
    pub fn entry_copy_bytes(&self, value: &Value) -> usize {
        if let Value::Object(h) = value
            && matches!(self.inspect(*h), Ok(Object::Entry(_)))
        {
            Session::slot_bytes() + size_of::<(Value, Value)>()
        } else {
            0
        }
    }

    /// A session alias copies a boxed entry. Local aliases and direct
    /// writes into variable cells store the supplied value as-is.
    pub fn reference_write_growth(&self, h: Handle, value: &Value) -> usize {
        if let Ok(Object::Reference(r)) = self.inspect(h)
            && matches!(
                r.target,
                ReferenceTarget::Alias {
                    kind: VariableKind::Session,
                    ..
                }
            )
        {
            self.entry_copy_bytes(value)
        } else {
            0
        }
    }

    pub fn set_reference(&mut self, h: Handle, value: Value) -> Result<(), Error> {
        self.session.validate(&value)?;
        // A session variable copies boxed value types. A function slot
        // stores the original box, even while the function is active.
        let Object::Reference(r) = self.inspect(h)? else {
            return Err(Error::InvalidElementType);
        };
        let (cell, value) = match &r.target {
            ReferenceTarget::Alias {
                cell,
                kind: VariableKind::Session,
            } => (*cell, self.copy_entry(value)?),
            ReferenceTarget::Alias { cell, .. } => (*cell, value),
            ReferenceTarget::Cell(_) => (h, value),
        };
        let slot = self.slot_mut(cell)?;
        let Object::Reference(reference) = &mut slot.object else {
            return Err(Error::InvalidElementType);
        };
        slot.version = slot.version.wrapping_add(1);
        reference.target = ReferenceTarget::Cell(value);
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
            (Value::Utf16(s), CursorKind::Runes) => {
                // Lone surrogates decode as one replacement character, but
                // a rune cursor must never split a valid surrogate pair.
                for i in [e.start, e.next, e.end] {
                    if i > 0
                        && i < s.len()
                        && (0xd800..=0xdbff).contains(&s[i - 1])
                        && (0xdc00..=0xdfff).contains(&s[i])
                    {
                        return Err(Error::InvalidElementType);
                    }
                }
                s.len()
            }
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
    pub fn serialization_info(&mut self, object_type: TypeRef) -> Handle {
        self.allocate(Object::SerializationInfo(Box::new(SerializationInfo {
            object_type,
            fields: Rc::default(),
            positions: Default::default(),
            assembly: None,
            full_name: None,
        })))
    }
    pub fn add_field(&mut self, h: Handle, field: SerializationField) -> Result<bool, Error> {
        self.session.validate(&field.value)?;
        let Object::SerializationInfo(info) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        if field.name == ClrString::Null {
            return Err(Error::NullKey);
        }
        let std::collections::hash_map::Entry::Vacant(slot) =
            info.positions.entry(field.name.clone())
        else {
            return Ok(false);
        };
        slot.insert(info.fields.len());
        // Cursors retain the fields visible at creation, in insertion order.
        Rc::make_mut(&mut info.fields).push(field);
        Ok(true)
    }
    pub fn set_serialization_type(&mut self, h: Handle, ty: TypeRef) -> Result<(), Error> {
        let Object::SerializationInfo(info) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        if ty != info.object_type {
            info.object_type = ty;
            info.assembly = None;
            info.full_name = None;
        }
        Ok(())
    }
    pub fn set_serialization_name(
        &mut self,
        h: Handle,
        assembly: bool,
        name: ClrString,
    ) -> Result<(), Error> {
        let Object::SerializationInfo(info) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        if name == ClrString::Null {
            return Err(Error::NullKey);
        }
        if assembly {
            info.assembly = Some(name);
        } else {
            info.full_name = Some(name);
        }
        Ok(())
    }

    /// SerializationInfo enumerators retain the fields present at creation.
    pub fn field_cursor(&mut self, h: Handle) -> Result<Handle, Error> {
        let Object::SerializationInfo(info) = self.inspect(h)? else {
            return Err(Error::InvalidElementType);
        };
        let cursor = FieldCursor {
            fields: info.fields.clone(),
            position: 0,
        };
        Ok(self.allocate(Object::FieldCursor(Box::new(cursor))))
    }
    pub fn advance_field(&mut self, h: Handle, reset: bool) -> Result<bool, Error> {
        let Object::FieldCursor(c) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        c.position = if reset {
            0
        } else {
            (c.position + 1).min(c.fields.len() + 1)
        };
        Ok(c.current().is_some())
    }
    pub fn current_field(&mut self, h: Handle) -> Result<Handle, Error> {
        let Object::FieldCursor(c) = self.inspect(h)? else {
            return Err(Error::InvalidElementType);
        };
        let field = c.current().ok_or(Error::IndexOutOfBounds)?.clone();
        Ok(self.allocate(Object::Field(Box::new(field))))
    }
    pub fn streaming_context(
        &mut self,
        state: enums::StreamingContextStates,
        payload: Value,
    ) -> Result<Handle, Error> {
        self.session.validate(&payload)?;
        Ok(self.allocate(Object::Context(Box::new(StreamingContext {
            state,
            payload,
            origin: None,
        }))))
    }

    /// Each [ref] conversion creates a distinct typed wrapper around the
    /// variable, even when two captures have the same type.
    pub fn capture_reference(
        &mut self,
        variable: Handle,
        kind: VariableKind,
        name: Rc<str>,
    ) -> Result<Handle, Error> {
        let cell = self.session.reference_cell(variable)?;
        Ok(self.allocate(Object::Reference(Box::new(Reference {
            target: ReferenceTarget::Alias { cell, kind },
            type_name: Some(name),
        }))))
    }

    pub fn reference_value(&self, h: Handle) -> Result<&Value, Error> {
        self.session.reference_value(h)
    }

    pub fn streaming_context_from_cell(
        &mut self,
        state: enums::StreamingContextStates,
        h: Handle,
    ) -> Result<Handle, Error> {
        let slot = self.session.slot(self.session.reference_cell(h)?)?;
        let snapshot = StreamingContext {
            state,
            payload: self.reference_value(h)?.clone(),
            origin: Some((slot.generation, slot.version)),
        };
        Ok(self.allocate(Object::Context(Box::new(snapshot))))
    }
}
