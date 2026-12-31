//! Native values can live in slots, the evaluator, or retained host results.
//! Use one identity set across all three. Heap handles themselves are inline
//! and the arena is scanned once, so cycles require no recursive traversal.
use super::*;

impl Session {
    /// Storage charged for an occupied arena slot, including its inline object.
    pub const fn slot_bytes() -> usize {
        size_of::<Option<Slot>>()
    }

    /// Native bytes currently charged to the session. Call [Session::collect]
    /// to reclaim unreachable slots after releasing retained objects.
    pub fn heap_bytes(&self) -> usize {
        let mut usage = HeapUsage::default();
        usage.visit_session(self);
        usage.into_bytes()
    }
}

impl Frame<'_> {
    /// Include values owned by the active evaluator in subsequent heap checks.
    pub fn replace_execution_heap(&mut self, roots: HeapUsage) -> HeapUsage {
        std::mem::replace(&mut self.execution_heap, roots)
    }

    /// An argument stays live while subsequent arguments are evaluated.
    pub fn account_operand(&mut self, value: &Value) {
        if self.execution_limits().heap_bytes.is_some() {
            self.execution_heap.value(value);
        }
    }

    /// Snapshot immutable allocations for a batch of related checks. Mutable
    /// culture roots are weak and remeasured without keeping objects alive.
    pub fn heap_usage(&self) -> HeapUsage {
        let mut usage = self.execution_heap.clone();
        usage.visit_session(self.session);
        if let Some(separator) = &self.output_field_separator {
            usage.clr(separator);
        }
        usage
    }

    pub fn heap_bytes(&self) -> usize {
        self.heap_usage().into_bytes()
    }
}

// Host aliases of the same scalar share both their registration and
// their Rc<Value>. Addresses are only compared, never dereferenced.
// An expired weak registration cannot match a new allocation at its address.
#[derive(Eq, PartialEq, Hash)]
pub(super) struct ScalarId {
    tag: std::mem::Discriminant<Value>,
    payload: *const (),
    suffix: Option<*const ()>,
}

impl Session {
    pub(super) fn retain_scalar(&mut self, value: Value) -> RetainedValue {
        let mut suffix = None;
        let payload = match &value {
            Value::Type(s) | Value::String(s) => Rc::as_ptr(s).cast(),
            Value::Utf16(s) => Rc::as_ptr(s).cast(),
            Value::BigInteger(n) => Rc::as_ptr(n).cast(),
            Value::Metadata(m) => Rc::as_ptr(m).cast(),
            Value::CultureComponent(c) => Rc::as_ptr(c).cast(),
            Value::Comparer(c) => c.allocation_id(),
            Value::Culture(c) => c.allocation_id(),
            Value::TypeSignature(sig) => {
                let (node, extra) = sig.allocation_ids();
                suffix = extra;
                node
            }
            _ => return RetainedValue::Inline(value),
        };
        let id = ScalarId {
            tag: std::mem::discriminant(&value),
            payload,
            suffix,
        };
        let roots = &mut self.retained_scalars;
        if let Some(shared) = roots.get(&id).and_then(Weak::upgrade) {
            return RetainedValue::Shared(shared);
        }
        if roots.len() == roots.capacity() {
            roots.retain(|_, v| v.strong_count() != 0);
        }
        let shared = Rc::new(value);
        roots.insert(id, Rc::downgrade(&shared));
        RetainedValue::Shared(shared)
    }
}

impl HeapUsage {
    fn limb_bytes(bits: u64) -> usize {
        usize::try_from(bits.div_ceil(u64::from(usize::BITS)))
            .unwrap_or(usize::MAX)
            .saturating_mul(size_of::<usize>())
    }
    /// Project the logical allocation of a signed arbitrary-width integer.
    pub fn big_integer_bytes(bits: u64) -> usize {
        Self::limb_bytes(bits)
            .saturating_add(2 * size_of::<usize>() + size_of::<num_bigint::BigInt>())
    }

    fn visit_session(&mut self, session: &Session) {
        self.session(session);
        for value in session.retained_scalars.values().filter_map(Weak::upgrade) {
            self.value(&value);
        }
    }

    pub fn clr(&mut self, text: &ClrString) {
        match text {
            ClrString::Null => {}
            ClrString::Text(s) => self.text(s),
            ClrString::Utf16(s) => {
                self.unique(s);
            }
        }
    }

    /// Charge the out-of-line storage of a value. Array elements and object
    /// handles are already included in their owning container or slot.
    pub fn value(&mut self, value: &Value) {
        match value {
            Value::String(s) => self.text(s),
            Value::Type(s) => {
                self.unique(s);
            }
            Value::Utf16(s) => {
                self.unique(s);
            }
            Value::BigInteger(n) => {
                if self.unique(n) {
                    self.add_bytes(Self::limb_bytes(n.bits()));
                }
            }
            Value::TypeSignature(signature) => signature.account(self),
            Value::Metadata(m) => {
                if self.unique(m) {
                    self.unique(&m.type_name);
                    self.unique(&m.text);
                    if let Some(owner) = &m.closed_owner {
                        owner.account(self);
                    }
                    for name in m.name.iter().chain(&m.owner) {
                        self.unique(name);
                    }
                }
            }
            Value::CultureComponent(c) => {
                if self.unique(c) {
                    self.text(&c.name);
                }
            }
            Value::Culture(c) => c.account(self),
            Value::Comparer(c) => c.account(self),
            Value::Object(_)
            | Value::AutomationNull
            | Value::StreamingContext(_)
            | Value::NullString
            | Value::DateTime(_)
            | Value::Rune(_)
            | Value::TimeSpan(_)
            | Value::DateOnly(_)
            | Value::TimeOnly(_)
            | Value::Enum(_)
            | Value::Null
            | Value::Boolean(_)
            | Value::Byte(_)
            | Value::SByte(_)
            | Value::Int16(_)
            | Value::UInt16(_)
            | Value::Int32(_)
            | Value::UInt32(_)
            | Value::Int64(_)
            | Value::UInt64(_)
            | Value::Single(_)
            | Value::Double(_)
            | Value::Decimal(_)
            | Value::Char(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copied_snapshots_remeasure_shared_culture_descendants() {
        let c = CultureInfo::new("fr-FR", false, false);
        let mut usage = HeapUsage::default();
        usage.value(&Value::Culture(c.clone()));
        let mut copy = usage.clone();
        let initial = usage.bytes();
        let parent = c.parent("fr");
        let parent_bytes = usage.bytes();
        assert!(parent_bytes > initial);
        copy.value(&Value::Culture(parent.clone()));
        assert_eq!(copy.bytes(), parent_bytes);
        let child = parent.console_fallback("en");
        let component = child.component("NumberFormatInfo");
        let expanded = usage.bytes();
        assert!(expanded > parent_bytes);
        copy.value(&Value::CultureComponent(component));
        assert_eq!(copy.bytes(), expanded);
        let source = CultureInfo::new("fr-CA", false, false);
        assert!(parent.set_format(source.component("NumberFormatInfo")));
        assert!(usage.bytes() > expanded);
        assert_eq!(copy.bytes(), usage.bytes());
    }

    #[test]
    fn retained_aliases_use_one_registration_per_distinct_typed_payload() {
        let mut s = Session::default();
        let data: Rc<str> = "A".into();
        let mut frame = s.frame();
        let records: Vec<_> = (0..10000)
            .map(|_| frame.retain(Value::String(data.clone())).unwrap())
            .collect();
        let other = frame.retain(Value::Type(data.clone())).unwrap();
        drop(frame);
        assert!(std::ptr::eq(records[0].value(), records[9999].value()));
        assert!(matches!(other.value(), Value::Type(_)));
        assert_eq!(s.retained_scalars.len(), 2);
        assert_eq!(s.heap_bytes(), 2 * size_of::<usize>() + 2);
        drop(records);
        s.collect();
        assert_eq!(s.heap_bytes(), 2 * size_of::<usize>() + 1);
        drop(other);
        s.collect();
        assert_eq!(s.retained_scalars.len(), 0);
    }
}
