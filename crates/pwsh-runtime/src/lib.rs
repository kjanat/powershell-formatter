#![doc = include_str!("../README.md")]

use std::rc::Rc;
use std::rc::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

/// One record or no emission. An emitted null is `Some(Value::Null)`.
pub type Output = Option<Value>;

/// Storage equality compares tags and payloads, with identity for objects.
/// PowerShell operators will supply their own conversions and case semantics.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    Byte(u8),
    SByte(i8),
    Int16(i16),
    UInt16(u16),
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Single(f32),
    Double(f64),
    Decimal(Decimal),
    String(Rc<str>),
    Object(Handle),
}

/// Exact base-ten representation. The three coefficient words are low to high.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Decimal {
    pub coefficient: [u32; 3],
    pub negative: bool,
    scale: u8,
}

impl Decimal {
    pub fn new(coefficient: [u32; 3], negative: bool, scale: u8) -> Option<Self> {
        (scale <= 28).then_some(Self {
            coefficient,
            negative,
            scale,
        })
    }

    pub fn scale(self) -> u8 {
        self.scale
    }
}

/// A non-owning identity. Copying it never pins a slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handle {
    index: usize,
    generation: u64,
}

/// A host root. Clones independently keep the reachable graph alive in its session.
#[must_use = "dropping the last retained root permits collection"]
#[derive(Clone, Debug)]
pub struct Retained {
    value: Value,
    _root: Option<Rc<()>>,
}

impl Retained {
    pub fn value(&self) -> &Value {
        &self.value
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    StaleHandle,
    ExpectedArray,
    ExpectedDictionary,
    IndexOutOfBounds,
}

/// An immutable view. Only frame methods can install new object edges.
#[derive(Debug)]
pub enum Object {
    Array(Vec<Value>),
    Dictionary(Dictionary),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    Ordered,
    Unordered,
}

/// String keys retain the first spelling. Only ordered dictionaries guarantee
/// insertion order. Both use a small linear table for now.
#[derive(Debug)]
pub struct Dictionary {
    order: Order,
    entries: Vec<(String, Value)>,
}

/// Fold one character for ordinal case-insensitive lookup. Preserve scalar
/// boundaries (ß does not become SS) and the invariant I/S exceptions.
pub fn ordinal_uppercase(c: char) -> char {
    // Rust expands Greek iota subscripts in full uppercase. Ordinal
    // comparison uses the corresponding one-character Unicode mapping.
    match c {
        'ı' | 'ſ' => return c,
        '\u{1f80}'..='\u{1f87}' | '\u{1f90}'..='\u{1f97}' | '\u{1fa0}'..='\u{1fa7}' => {
            return char::from_u32(u32::from(c) + 8).unwrap();
        }
        '\u{1fb3}' => return '\u{1fbc}',
        '\u{1fc3}' => return '\u{1fcc}',
        '\u{1ff3}' => return '\u{1ffc}',
        _ => {}
    }
    let mut upper = c.to_uppercase();
    let first = upper.next().unwrap();
    if upper.next().is_none() { first } else { c }
}

impl Dictionary {
    pub fn order(&self) -> Order {
        self.order
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|(name, _)| {
            if name.is_ascii() && key.is_ascii() {
                name.eq_ignore_ascii_case(key)
            } else {
                name.chars()
                    .map(ordinal_uppercase)
                    .eq(key.chars().map(ordinal_uppercase))
            }
        })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.position(key).map(|i| &self.entries[i].1)
    }
}

struct Slot {
    generation: u64,
    host: Weak<()>,
    object: Object,
}

/// One long-lived heap. Dropping the session invalidates all its handles,
/// including retained ones. Slots are reused with a fresh process-wide ID.
#[derive(Default)]
pub struct Session {
    slots: Vec<Option<Slot>>,
    free: Vec<usize>,
    work: Vec<usize>,
    marked: Vec<bool>,
}

impl Session {
    pub fn frame(&mut self) -> Frame<'_> {
        Frame { session: self }
    }

    /// Occupied slots, including unreachable objects pending collection.
    pub fn live_objects(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    /// High-water slot count, including free slots reserved for reuse.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    fn slot(&self, handle: Handle) -> Result<&Slot, Error> {
        self.slots
            .get(handle.index)
            .and_then(Option::as_ref)
            .filter(|s| s.generation == handle.generation)
            .ok_or(Error::StaleHandle)
    }

    pub fn inspect(&self, handle: Handle) -> Result<&Object, Error> {
        Ok(&self.slot(handle)?.object)
    }

    fn validate(&self, value: &Value) -> Result<(), Error> {
        if let Value::Object(h) = value {
            self.slot(*h)?;
        }
        Ok(())
    }

    /// Reclaim objects after the host releases roots between runs.
    pub fn collect(&mut self) {
        self.trace(&[]);
    }

    fn trace(&mut self, roots: &[Value]) {
        // Mark on enqueue so a million aliases still need one work entry.
        self.marked.resize(self.slots.len(), false);
        self.marked.fill(false);
        let mut enqueue = |work: &mut Vec<usize>, index: usize| {
            if !self.marked[index] {
                self.marked[index] = true;
                work.push(index);
            }
        };
        for (i, slot) in self.slots.iter().enumerate() {
            if slot.as_ref().is_some_and(|s| s.host.strong_count() != 0) {
                enqueue(&mut self.work, i);
            }
        }
        let mut visit = |work: &mut Vec<usize>, value: &Value| {
            if let Value::Object(h) = value {
                enqueue(work, h.index);
            }
        };
        for root in roots {
            visit(&mut self.work, root);
        }
        // Every edge and supplied root was checked before entering the graph.
        while let Some(index) = self.work.pop() {
            let slot = self.slots[index].as_ref().unwrap();
            match &slot.object {
                Object::Array(items) => {
                    for value in items {
                        visit(&mut self.work, value);
                    }
                }
                Object::Dictionary(map) => {
                    for (_, value) in map.entries() {
                        visit(&mut self.work, value);
                    }
                }
            }
        }
        for (index, entry) in self.slots.iter_mut().enumerate() {
            if !self.marked[index] && entry.take().is_some() {
                self.free.push(index);
            }
        }
    }
}

/// A run's allocation scope. No implicit collection during the run.
/// Drop sweeps everything except host roots and their descendants, including
/// on early error, cancellation or unwinding.
pub struct Frame<'a> {
    session: &'a mut Session,
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        self.session.collect();
    }
}

impl Frame<'_> {
    fn allocate(&mut self, object: Object) -> Handle {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let generation = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("object identities exhausted");
        let slot = Some(Slot {
            generation,
            host: Weak::new(),
            object,
        });
        let index = if let Some(index) = self.session.free.pop() {
            self.session.slots[index] = slot;
            index
        } else {
            self.session.slots.push(slot);
            self.session.slots.len() - 1
        };
        Handle { index, generation }
    }

    pub fn array(&mut self, items: Vec<Value>) -> Result<Handle, Error> {
        for value in &items {
            self.session.validate(value)?;
        }
        Ok(self.allocate(Object::Array(items)))
    }

    pub fn dictionary(&mut self, order: Order) -> Handle {
        self.allocate(Object::Dictionary(Dictionary {
            order,
            entries: Vec::new(),
        }))
    }

    pub fn inspect(&self, handle: Handle) -> Result<&Object, Error> {
        self.session.inspect(handle)
    }

    fn slot_mut(&mut self, handle: Handle) -> Result<&mut Slot, Error> {
        self.session.slot(handle)?;
        Ok(self.session.slots[handle.index].as_mut().unwrap())
    }

    pub fn replace(&mut self, array: Handle, index: usize, value: Value) -> Result<(), Error> {
        self.session.validate(&value)?;
        let Object::Array(items) = &mut self.slot_mut(array)?.object else {
            return Err(Error::ExpectedArray);
        };
        *items.get_mut(index).ok_or(Error::IndexOutOfBounds)? = value;
        Ok(())
    }

    pub fn set(&mut self, map: Handle, key: &str, value: Value) -> Result<(), Error> {
        self.session.validate(&value)?;
        let Object::Dictionary(dict) = &mut self.slot_mut(map)?.object else {
            return Err(Error::ExpectedDictionary);
        };
        if let Some(i) = dict.position(key) {
            dict.entries[i].1 = value;
        } else {
            dict.entries.push((key.to_owned(), value));
        }
        Ok(())
    }

    /// Promote a return value to a host root before the frame ends.
    pub fn retain(&mut self, value: Value) -> Result<Retained, Error> {
        let root = if let Value::Object(h) = value {
            let slot = self.slot_mut(h)?;
            Some(slot.host.upgrade().unwrap_or_else(|| {
                let root = Rc::new(());
                slot.host = Rc::downgrade(&root);
                root
            }))
        } else {
            None
        };
        Ok(Retained { value, _root: root })
    }

    /// Occupied slots since the last collection, including host roots.
    pub fn live_objects(&self) -> usize {
        self.session.live_objects()
    }

    /// Explicit safepoint. Pass every live script value, including temporaries.
    /// Omitted handles may become stale. Host roots are always included.
    pub fn collect(&mut self, roots: &[Value]) -> Result<(), Error> {
        for root in roots {
            self.session.validate(root)?;
        }
        self.session.trace(roots);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_state() {
        println!(
            "Value={} Handle={} Object={} Slot={} Option<Slot>={} Retained={}",
            size_of::<Value>(),
            size_of::<Handle>(),
            size_of::<Object>(),
            size_of::<Slot>(),
            size_of::<Option<Slot>>(),
            size_of::<Retained>()
        );
        let mut session = Session::default();
        for _ in 0..10_000 {
            let root = {
                let mut frame = session.frame();
                let a = frame.dictionary(Order::Unordered);
                let b = frame.array(vec![Value::Object(a)]).unwrap();
                frame.set(a, "back", Value::Object(b)).unwrap();
                frame.retain(Value::Object(a)).unwrap()
            };
            assert_eq!(session.live_objects(), 2);
            drop(root);
            session.collect();
            assert_eq!(session.live_objects(), 0);
            assert_eq!(session.slot_count(), 2);
        }
        println!(
            "10,000 cycles, {} slots, {} live after collection",
            session.slot_count(),
            session.live_objects()
        );
    }
}
