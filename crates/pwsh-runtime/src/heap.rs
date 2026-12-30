//! Accounting for the native heap owned by a session. Walk occupied slots
//! once. A Handle is an edge to another slot, never a request to recurse.
use super::ClrString;
use super::Handle;
use super::Object;
use super::Session;
use super::Value;
use super::ViewKind;
use super::adapted::ReferenceTarget;
use std::collections::HashSet;
use std::rc::Rc;

/// A census of allocations reachable through one set of roots. Keep those
/// roots alive for the duration of the census so allocation identities are
/// stable. Saturation prevents large requests from wrapping to small charges.
#[derive(Clone, Default)]
pub struct HeapUsage {
    bytes: usize,
    seen: HashSet<*const ()>,
    strings: HashSet<*const ()>,
    pub(super) cultures: super::calendar::CultureRoots,
}

impl HeapUsage {
    pub fn bytes(&self) -> usize {
        if self.cultures.is_empty() {
            return self.bytes;
        }
        // Keep descendants out of the reusable snapshot. A subsequent
        // read can observe new children even when the roots did not change.
        self.clone().into_bytes()
    }

    pub(super) fn into_bytes(mut self) -> usize {
        std::mem::take(&mut self.cultures).account(&mut self);
        self.bytes
    }

    pub fn add_bytes(&mut self, n: usize) {
        self.bytes = self.bytes.saturating_add(n);
    }

    pub fn add_items<T>(&mut self, count: usize) {
        self.add_bytes(count.saturating_mul(size_of::<T>()));
    }

    /// Byte growth of an amortized vector reserve, accounting for spare
    /// capacity. The projection is checked against actual capacities in tests.
    pub fn vec_growth<T>(capacity: usize, required: usize) -> usize {
        Self::grown_capacity::<T>(capacity, required)
            .saturating_sub(capacity)
            .saturating_mul(size_of::<T>())
    }

    pub(crate) fn grown_capacity<T>(capacity: usize, required: usize) -> usize {
        if required <= capacity {
            return capacity;
        }
        let minimum = match size_of::<T>() {
            1 => 8,
            0 | 2..=1024 => 4,
            _ => 1,
        };
        capacity.saturating_mul(2).max(required).max(minimum)
    }

    fn first<T: ?Sized>(&mut self, value: &Rc<T>) -> bool {
        if self.seen.insert(Rc::as_ptr(value).cast::<()>()) {
            self.add_items::<usize>(2); // strong and weak reference counts
            true
        } else {
            false
        }
    }

    /// Charge the allocation once. The caller visits separately allocated
    /// children only when this returns true.
    pub fn unique<T: ?Sized>(&mut self, value: &Rc<T>) -> bool {
        if self.first(value) {
            self.add_bytes(size_of_val(value.as_ref()));
            true
        } else {
            false
        }
    }

    /// Charge at least the CLR UTF-16 size, and also cover longer UTF-8 storage.
    pub fn text(&mut self, s: &Rc<str>) {
        // An Rc<str> can also appear as a raw type name. Count the
        // UTF-16 premium once, independently of traversal order.
        self.unique(s);
        if self.strings.insert(Rc::as_ptr(s).cast()) {
            self.add_bytes(
                s.encode_utf16()
                    .count()
                    .saturating_mul(2)
                    .saturating_sub(s.len()),
            );
        }
    }

    pub fn values(&mut self, items: &[Value]) {
        for item in items {
            self.value(item);
        }
    }

    pub(super) fn session(&mut self, session: &Session) {
        self.add_bytes(session.live_objects().saturating_mul(Session::slot_bytes()));
        // Read raw slots. Resolving a read-only dictionary via inspect()
        // would charge its owner's table twice and miss the wrapper.
        for slot in session.slots.iter().flatten() {
            self.object(&slot.object);
        }
        // Only live identities in these weak caches count. Empty buckets
        // and the collector's reusable free, work and mark buffers do not.
        self.add_items::<((Handle, ViewKind), Handle)>(session.views.len());
        self.add_items::<(Handle, Vec<Handle>)>(session.entry_owners.len());
        for owners in session.entry_owners.values() {
            self.add_items::<Handle>(owners.capacity());
        }
        self.add_items::<(String, crate::CultureInfo)>(session.cached_cultures.len());
        for (key, culture) in &session.cached_cultures {
            self.add_bytes(key.capacity());
            culture.account(self);
        }
    }

    pub(crate) fn boxed<T: ?Sized>(&mut self, item: &T) {
        self.add_bytes(size_of_val(item));
    }

    fn object(&mut self, object: &Object) {
        match object {
            Object::Managed(m) => {
                self.boxed(m.as_ref());
                m.account(self);
            }
            Object::View(_) | Object::FormatterConverter => {}
            Object::Array(array) => array.account(self),
            Object::Dictionary(map) => map.account(self),
            Object::List(list) => {
                self.boxed(list.as_ref());
                list.account(self);
            }
            Object::Reference(r) => {
                self.boxed(r.as_ref());
                if let Some(name) = &r.type_name {
                    self.text(name);
                }
                if let ReferenceTarget::Cell(value) = &r.target {
                    self.value(value);
                }
            }
            Object::Enumerator(e) => {
                self.boxed(e.as_ref());
                self.value(&e.source);
                if let Some(value) = &e.current {
                    self.value(value);
                }
            }
            Object::SerializationInfo(info) => {
                self.boxed(info.as_ref());
                info.account(self);
            }
            Object::FieldCursor(c) => {
                self.boxed(c.as_ref());
                c.account(self);
            }
            Object::Field(f) => {
                self.boxed(f.as_ref());
                f.account(self);
            }
            Object::Context(c) => {
                self.boxed(c.as_ref());
                self.value(&c.payload);
            }
            Object::Member(m) => {
                self.boxed(m.as_ref());
                self.value(&m.receiver);
            }
            Object::Entry(entry) => {
                self.boxed(entry.as_ref());
                self.value(&entry.0);
                self.value(&entry.1);
            }
            Object::StringCollection(items) => {
                self.add_items::<ClrString>(items.capacity());
                for item in items {
                    self.clr(item);
                }
            }
        }
    }
}
