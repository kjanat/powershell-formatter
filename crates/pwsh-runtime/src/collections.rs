//! Ordered dictionary aliases and the ArrayList exposed by Keys.SyncRoot.
use super::Collator;
use super::Dictionary;
use super::Error;
use super::Frame;
use super::Handle;
use super::Object;
use super::Order;
use super::StringComparer;
use super::Value;
use super::ViewKind;
use super::enums::StringComparison;
use super::ordinal_uppercase;
use std::borrow::Cow;
use std::rc::Rc;

mod index;
pub(super) use index::Entries;

/// String key comparison fixed at dictionary construction. Both kinds
/// of PowerShell literal use OrdinalIgnoreCase. Parameterless CLR constructors
/// use Default, which has the same string equality as Ordinal but serializes
/// a null comparer. Nested fields and non-string keys use CLR equality.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DictionaryComparer {
    Default,
    Ordinal,
    OrdinalIgnoreCase,
    Culture(Rc<CultureComparer>),
}

/// Keep the captured culture and its compiled collation rules together.
/// Clones, aliases and detached indexes can all share this immutable state.
pub struct CultureComparer {
    source: StringComparer,
    collator: Collator,
}

impl std::fmt::Debug for CultureComparer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.fmt(f)
    }
}

impl PartialEq for CultureComparer {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl Eq for CultureComparer {}

#[derive(Clone, Copy)]
enum Text<'a> {
    Utf8(&'a str),
    Utf16(&'a [u16]),
}

impl<'a> Text<'a> {
    fn from_key(value: &'a Value) -> Option<Self> {
        match value {
            Value::String(s) => Some(Self::Utf8(s)),
            Value::Utf16(s) => Some(Self::Utf16(s)),
            _ => None,
        }
    }

    fn utf16(self) -> Cow<'a, [u16]> {
        match self {
            Self::Utf8(s) => Cow::Owned(s.encode_utf16().collect()),
            Self::Utf16(s) => Cow::Borrowed(s),
        }
    }
}

// Ordinal casing follows Unicode scalars. Unpaired surrogates survive
// comparison and hashing verbatim, distinct from the replacement character.
fn scalar(c: char, insensitive: bool) -> u32 {
    u32::from(if insensitive { ordinal_uppercase(c) } else { c })
}
fn chars(s: &str, insensitive: bool) -> impl Iterator<Item = u32> + '_ {
    s.chars().map(move |c| scalar(c, insensitive))
}
fn units(raw: &[u16], insensitive: bool) -> impl Iterator<Item = u32> + '_ {
    char::decode_utf16(raw.iter().copied()).map(move |unit| match unit {
        Ok(c) => scalar(c, insensitive),
        Err(e) => u32::from(e.unpaired_surrogate()),
    })
}

impl DictionaryComparer {
    /// Bind a StringComparer once. CurrentCulture refers to the culture
    /// captured by the comparer, even if the host has since switched sessions.
    pub fn new(source: StringComparer) -> Option<Self> {
        Some(match source.mode() {
            StringComparison::Ordinal => Self::Ordinal,
            StringComparison::OrdinalIgnoreCase => Self::OrdinalIgnoreCase,
            _ => {
                let collator = Collator::with_options(source.culture(), source.options())?;
                Self::Culture(Rc::new(CultureComparer { source, collator }))
            }
        })
    }

    /// The comparer serialized as KeyComparer, or None for the CLR default.
    pub fn string_comparer(&self) -> Option<StringComparer> {
        match self {
            Self::Default => None,
            Self::Ordinal => Some(StringComparison::Ordinal.into()),
            Self::OrdinalIgnoreCase => Some(StringComparison::OrdinalIgnoreCase.into()),
            Self::Culture(c) => Some(c.source.clone()),
        }
    }

    fn matches_text(&self, a: Text<'_>, b: Text<'_>) -> bool {
        if let Self::Culture(c) = self {
            return c.collator.compare_utf16(&a.utf16(), &b.utf16()).is_eq();
        }
        let insensitive = matches!(self, Self::OrdinalIgnoreCase);
        match (a, b) {
            (Text::Utf8(x), Text::Utf8(y)) if !insensitive => x == y,
            (Text::Utf8(x), Text::Utf8(y)) if x.is_ascii() && y.is_ascii() => {
                x.eq_ignore_ascii_case(y)
            }
            (Text::Utf8(x), Text::Utf8(y)) => chars(x, insensitive).eq(chars(y, insensitive)),
            (Text::Utf16(x), Text::Utf16(y)) if !insensitive => x == y,
            (Text::Utf16(x), Text::Utf16(y)) => units(x, insensitive).eq(units(y, insensitive)),
            (Text::Utf16(x), Text::Utf8(y)) | (Text::Utf8(y), Text::Utf16(x)) => {
                units(x, insensitive).eq(chars(y, insensitive))
            }
        }
    }

    fn matches_name(&self, value: &Value, name: &str) -> bool {
        Text::from_key(value).is_some_and(|key| self.matches_text(key, Text::Utf8(name)))
    }

    fn matches(&self, probe: Key<'_>, stored: &Value) -> bool {
        match (Text::from_key(probe.value), Text::from_key(stored)) {
            (Some(a), Some(b)) => self.matches_text(a, b),
            (None, None) => probe.session.equals(probe.value, stored),
            _ => false,
        }
    }
}

/// A borrowed lookup operand. The session resolves boxed value types while
/// reference types retain identity. The target dictionary selects the comparer.
#[derive(Clone, Copy)]
pub struct Key<'a> {
    session: &'a super::Session,
    value: &'a Value,
}

// StreamingContext compares its payload with Object.ReferenceEquals. Two
// separately supplied inline primitives are separate boxes. Reusing an
// existing context retains its box through the context's own handle.
fn same_payload(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => a == b,
        (Value::String(a), Value::String(b)) => Rc::ptr_eq(a, b),
        (Value::Utf16(a), Value::Utf16(b)) => Rc::ptr_eq(a, b),
        (Value::Culture(a), Value::Culture(b)) => a.same_instance(b),
        (Value::CultureComponent(a), Value::CultureComponent(b)) => Rc::ptr_eq(a, b),
        (Value::Metadata(a), Value::Metadata(b)) => Rc::ptr_eq(a, b),
        // Types and named comparer singletons are represented by their CLR name.
        (Value::Type(a), Value::Type(b)) => a == b,
        (Value::TypeSignature(a), Value::TypeSignature(b)) => a == b,
        (Value::Comparer(a), Value::Comparer(b)) => a.same_instance(b),
        (Value::Null, Value::Null)
        | (Value::NullString, Value::NullString)
        | (Value::AutomationNull, Value::AutomationNull) => true,
        _ => false,
    }
}

impl super::Session {
    pub fn key<'a>(&'a self, value: &'a Value) -> Key<'a> {
        Key {
            session: self,
            value,
        }
    }

    /// CLR equality with heap access. Follow boxed DictionaryEntry fields
    /// iteratively. A repeated pair closes a cycle without following array
    /// or dictionary references, which compare by identity.
    pub fn equals(&self, left: &Value, right: &Value) -> bool {
        if !matches!(left, Value::Object(_)) && !matches!(right, Value::Object(_)) {
            return left.clr_equals(right);
        }
        let mut pending = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = (left, right);
        loop {
            let (a, b) = current;
            if !a.clr_equals(b) {
                match (a, b) {
                    (Value::Object(h), Value::StreamingContext(state))
                    | (Value::StreamingContext(state), Value::Object(h))
                        if matches!(self.inspect(*h), Ok(Object::Context(c)) if c.state==*state && c.payload==Value::Null) =>
                        {}
                    (Value::Object(a), Value::Object(b)) => {
                        match (self.inspect(*a), self.inspect(*b)) {
                            (Ok(Object::Context(x)), Ok(Object::Context(y)))
                                if x.state == y.state
                                    && (x.origin.is_some() && x.origin == y.origin
                                        || same_payload(&x.payload, &y.payload)) => {}
                            (Ok(Object::Field(x)), Ok(Object::Field(y)))
                                if x.name == y.name && x.declared == y.declared =>
                            {
                                if seen.insert((*a, *b)) {
                                    current = (&x.value, &y.value);
                                    continue;
                                }
                            }
                            (Ok(Object::Entry(x)), Ok(Object::Entry(y))) => {
                                // The common shallow comparison needs neither a
                                // traversal stack nor a visited-pair allocation.
                                if !matches!(x.0, Value::Object(_))
                                    && !matches!(x.1, Value::Object(_))
                                    && !matches!(y.0, Value::Object(_))
                                    && !matches!(y.1, Value::Object(_))
                                {
                                    if !x.0.clr_equals(&y.0) || !x.1.clr_equals(&y.1) {
                                        return false;
                                    }
                                } else if seen.insert((*a, *b)) {
                                    pending.push((&x.1, &y.1));
                                    current = (&x.0, &y.0);
                                    continue;
                                }
                            }
                            _ => return false,
                        }
                    }
                    _ => return false,
                }
            }
            let Some(next) = pending.pop() else {
                return true;
            };
            current = next;
        }
    }
}

impl Frame<'_> {
    pub fn key<'a>(&'a self, value: &'a Value) -> Key<'a> {
        self.session.key(value)
    }
    pub fn equals(&self, left: &Value, right: &Value) -> bool {
        self.session.equals(left, right)
    }
}

impl Key<'_> {
    fn is_entry(self) -> bool {
        matches!(self.value, Value::Object(h) if matches!(self.session.inspect(*h), Ok(Object::Entry(_))))
    }

    /// Compare as a PowerShell dictionary literal. When inspecting a
    /// particular store, use [`Dictionary::matches_key`] instead.
    pub fn matches(self, stored: &Value) -> bool {
        DictionaryComparer::OrdinalIgnoreCase.matches(self, stored)
    }
}

// Compute positions under a shared borrow, before taking the mutable borrow
// for a write. The ordered backing list may have diverged from the lookup.
struct Positions {
    hash: u64,
    lookup: Option<usize>,
    visible: Option<usize>,
}

#[derive(Debug, Default)]
pub(super) struct Ordered {
    backing: Option<Handle>,
    initial_capacity: i32,
    capacity: usize,
    // CLR OrderedDictionary keeps a hashtable independent of its ArrayList.
    // A case-only key update replaces the visible DictionaryEntry but the
    // hashtable still knows the first spelling. Direct ArrayList mutations
    // also affect only the visible side.
    lookup: Option<Box<Entries>>,
    // The exposed ArrayList contains boxed DictionaryEntry structs. Allocate
    // stable boxes lazily for direct Item access and enumerator cursors.
    boxes: Option<Vec<Option<Handle>>>,
}

struct ListInfo {
    root: Handle,
    start: usize,
    len: usize,
    capacity: usize,
    version: u64,
}

fn grow(capacity: &mut usize, required: usize) {
    if required > *capacity {
        *capacity = required.max(if *capacity == 0 {
            4
        } else {
            capacity.saturating_mul(2).min(0x7fff_ffc7)
        });
    }
}

// The CLR stores the bucket count in SerializationInfo. Constructing with
// a capacity picks a prime after truncating capacity / loadFactor, whereas
// an expansion picks a prime at least twice as large as the old table.
const LOAD_FACTOR: f32 = 0.72;
const MAX_HASH_SIZE: u32 = 0x7fff_ffc3;
fn hash_prime(min: u32) -> u32 {
    const PRIMES: &[u32] = &[
        3, 7, 11, 17, 23, 29, 37, 47, 59, 71, 89, 107, 131, 163, 197, 239, 293, 353, 431, 521, 631,
        761, 919, 1103, 1327, 1597, 1931, 2333, 2801, 3371, 4049, 4861, 5839, 7013, 8419, 10103,
        12143, 14591, 17519, 21023, 25229, 30293, 36353, 43627, 52361, 62851, 75431, 90523, 108631,
        130363, 156437, 187751, 225307, 270371, 324449, 389357, 467237, 560689, 672827, 807403,
        968897, 1162687, 1395263, 1674319, 2009191, 2411033, 2893249, 3471899, 4166287, 4999559,
        5999471, 7199369,
    ];
    if let Some(&size) = PRIMES.iter().find(|&&n| n >= min) {
        return size;
    }
    // HashHelpers avoids primes one greater than a multiple of HashPrime.
    for n in ((min | 1)..MAX_HASH_SIZE).step_by(2) {
        if !(n - 1).is_multiple_of(101) && !(3..=n.isqrt()).step_by(2).any(|p| n.is_multiple_of(p))
        {
            return n;
        }
    }
    MAX_HASH_SIZE
}

impl Dictionary {
    /// OrderedDictionary stores the signed constructor argument until
    /// a method first needs its backing ArrayList or Hashtable.
    pub fn invalid_ordered_capacity(&self) -> Option<i32> {
        let n = self.ordered.as_ref()?.initial_capacity;
        (n < 0).then_some(n)
    }

    pub fn comparer(&self) -> &DictionaryComparer {
        self.entries.comparer()
    }

    /// Compare a key against a visible entry, including detached ordered views.
    pub fn matches_key(&self, probe: Key<'_>, stored: &Value) -> bool {
        self.comparer().matches(probe, stored)
    }

    pub fn version(&self) -> u64 {
        u64::from(self.version)
    }

    /// Serialized bucket count. Removals and Clear keep the expanded table.
    pub fn hash_size(&self) -> usize {
        self.hash_size as usize
    }

    fn prepare_insert(&mut self) {
        if self.ordered.is_none()
            && self.entries.len() >= (self.hash_size as f32 * LOAD_FACTOR) as usize
        {
            self.hash_size = hash_prime(self.hash_size.saturating_mul(2));
            self.bump();
        }
    }

    pub(super) fn backing(&self) -> Option<Handle> {
        self.ordered.as_ref()?.backing
    }

    /// The backing table retains the original key for duplicate-key errors.
    pub fn original_key(&self, key: Key<'_>) -> Option<&Value> {
        self.lookup().get_pair(key).map(|(k, _)| k)
    }

    fn detached(&self) -> Option<&Entries> {
        self.ordered.as_ref()?.lookup.as_deref()
    }
    fn detached_mut(&mut self) -> Option<&mut Entries> {
        self.ordered.as_mut()?.lookup.as_deref_mut()
    }

    pub(super) fn lookup(&self) -> &Entries {
        self.detached().unwrap_or(&self.entries)
    }

    /// Entries copied by IDictionary.CopyTo. OrderedDictionary delegates to
    /// its backing hashtable, which can differ from the visible list returned
    /// by [`Self::entries`] in key spelling, values and even membership.
    pub fn lookup_entries(&self) -> impl ExactSizeIterator<Item = &(Value, Value)> {
        self.lookup().iter()
    }

    pub(super) fn boxed_entries(&self) -> impl Iterator<Item = Handle> + '_ {
        self.ordered
            .as_ref()
            .and_then(|state| state.boxes.as_deref())
            .unwrap_or_default()
            .iter()
            .flatten()
            .copied()
    }

    fn boxes_mut(&mut self) -> Option<&mut Vec<Option<Handle>>> {
        self.ordered.as_mut()?.boxes.as_mut()
    }

    pub(super) fn trace_pairs(&self) -> impl Iterator<Item = &(Value, Value)> {
        self.entries
            .iter()
            .chain(self.detached().into_iter().flat_map(|table| table.iter()))
    }

    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
        if let Some(state) = self.ordered.as_mut() {
            grow(&mut state.capacity, self.entries.len());
        }
    }

    fn positions(&self, probe: Key<'_>) -> Positions {
        let hash = probe.fingerprint(self.comparer());
        let lookup = self.lookup().position(probe, hash);
        let visible = if self.ordered.is_some() && lookup.is_some() && probe.is_entry() {
            // OrderedDictionary searches its list by the key's current value.
            // A mutable key may have moved to another hash bucket since insertion.
            self.entries
                .iter()
                .position(|(key, _)| self.matches_key(probe, key))
        } else if self.detached().is_some() {
            self.entries.position(probe, hash)
        } else {
            lookup
        };
        Positions {
            hash,
            lookup,
            visible,
        }
    }

    fn put(&mut self, key: Value, value: Value, positions: Positions) -> Result<(), Error> {
        self.prepare_insert();
        let Some(slot) = positions.lookup else {
            self.insert(self.entries.len(), key, value, positions.hash);
            return Ok(());
        };
        if let Some(state) = self.ordered.as_mut() {
            if state.lookup.is_none()
                && (self.entries[slot].0 != key || positions.visible != Some(slot))
            {
                state.lookup = Some(self.entries.clone());
            }
            // OrderedDictionary writes the hash table before searching the
            // list. A key removed through Keys.SyncRoot can still be found
            // by name, even when updating its list slot subsequently fails.
            let index = if let Some(lookup) = state.lookup.as_mut() {
                lookup.set_value(slot, value.clone());
                positions.visible.ok_or(Error::IndexOutOfBounds)?
            } else {
                slot
            };
            if let Some(boxes) = state.boxes.as_mut() {
                boxes[index] = None;
            }
            self.entries.replace(index, (key, value), positions.hash);
        } else {
            self.entries.set_value(slot, value);
        }
        self.bump();
        Ok(())
    }

    fn insert(&mut self, index: usize, key: Value, value: Value, hash: u64) {
        if let Some(table) = self.detached_mut() {
            table.insert(table.len(), (key.clone(), value.clone()), hash);
        }
        if let Some(boxes) = self.boxes_mut() {
            boxes.insert(index, None);
        }
        self.entries.insert(index, (key, value), hash);
        self.bump();
    }

    fn remove_at(&mut self, i: usize, lookup: Option<usize>) {
        if let Some(boxes) = self.boxes_mut() {
            boxes.remove(i);
        }
        self.entries.remove(i, self.ordered.is_some());
        if let (Some(table), Some(index)) = (self.detached_mut(), lookup) {
            table.remove(index, false);
        }
        self.bump();
    }

    pub(super) fn clear(&mut self) {
        if self.ordered.is_some() || !self.entries.is_empty() {
            self.entries.clear();
            if let Some(state) = self.ordered.as_mut() {
                state.lookup = None;
                state.boxes = None;
            }
            self.bump();
        }
    }
}

/// A standalone ArrayList or a live, version-checked range of another list.
#[derive(Debug)]
pub struct List {
    data: ListData,
}

#[derive(Debug)]
enum ListData {
    Owned {
        items: Vec<Value>,
        capacity: usize,
        version: u64,
    },
    Range {
        parent: Handle,
        offset: usize,
        count: usize,
        version: u64,
    },
}

impl List {
    pub fn is_range(&self) -> bool {
        matches!(self.data, ListData::Range { .. })
    }
    pub(super) fn trace(&self, mut visit: impl FnMut(&Value)) {
        match &self.data {
            ListData::Owned { items, .. } => items.iter().for_each(visit),
            ListData::Range { parent, .. } => visit(&Value::Object(*parent)),
        }
    }
}

impl Frame<'_> {
    /// Create a store with immutable key comparison for both linear and
    /// indexed lookups. Clones and read-only aliases preserve the comparer.
    pub fn dictionary_with_comparer(
        &mut self,
        order: Order,
        comparer: DictionaryComparer,
    ) -> Handle {
        self.allocate_dictionary(comparer, (order == Order::Ordered).then_some(0))
    }

    pub fn ordered_dictionary_with_capacity(
        &mut self,
        comparer: DictionaryComparer,
        capacity: i32,
    ) -> Handle {
        self.allocate_dictionary(comparer, Some(capacity))
    }

    fn allocate_dictionary(
        &mut self,
        comparer: DictionaryComparer,
        capacity: Option<i32>,
    ) -> Handle {
        self.allocate(Object::Dictionary(Dictionary {
            entries: Box::new(Entries::new(comparer)),
            version: 0,
            hash_size: 3,
            ordered: capacity.map(|initial_capacity| {
                Box::new(Ordered {
                    initial_capacity,
                    capacity: initial_capacity.max(0) as usize,
                    ..Ordered::default()
                })
            }),
        }))
    }

    pub fn read_only(&mut self, h: Handle) -> Result<Handle, Error> {
        let Object::Dictionary(d) = self.inspect(h)? else {
            return Err(Error::ExpectedDictionary);
        };
        if d.order() != Order::Ordered {
            return Err(Error::ExpectedDictionary);
        }
        let backing = self.map_owner(h)?;
        let alias = self.dictionary_with_comparer(Order::Ordered, d.comparer().clone());
        self.mutable_map(alias)?.ordered.as_mut().unwrap().backing = Some(backing);
        Ok(alias)
    }

    pub fn is_read_only(&self, h: Handle) -> bool {
        matches!(self.session.slot(h).map(|s|&s.object),Ok(Object::Dictionary(d)) if d.backing().is_some())
    }

    pub(super) fn map_owner(&self, h: Handle) -> Result<Handle, Error> {
        match &self.session.slot(h)?.object {
            Object::Dictionary(d) => Ok(d.backing().unwrap_or(h)),
            _ => Err(Error::ExpectedDictionary),
        }
    }

    pub(super) fn mutable_map(&mut self, h: Handle) -> Result<&mut Dictionary, Error> {
        let Object::Dictionary(d) = &mut self.slot_mut(h)?.object else {
            return Err(Error::ExpectedDictionary);
        };
        if d.backing().is_some() {
            return Err(Error::ReadOnly);
        }
        Ok(d)
    }

    pub fn initial_capacity(&self, h: Handle) -> Result<usize, Error> {
        let Object::Dictionary(d) = self.inspect(h)? else {
            return Err(Error::ExpectedDictionary);
        };
        usize::try_from(d.ordered.as_ref().map_or(0, |s| s.initial_capacity))
            .map_err(|_| Error::InvalidArrayShape)
    }
    pub fn set_initial_capacity(&mut self, h: Handle, capacity: usize) -> Result<(), Error> {
        let d = self.mutable_map(h)?;
        if let Some(state) = d.ordered.as_mut() {
            state.initial_capacity =
                i32::try_from(capacity).map_err(|_| Error::InvalidArrayShape)?;
            state.capacity = capacity.max(d.entries.len());
        } else {
            let min = capacity.max(d.entries.len()) as f32 / LOAD_FACTOR;
            if min > MAX_HASH_SIZE as f32 {
                return Err(Error::InvalidArrayShape);
            }
            d.hash_size = hash_prime(min as u32);
        }
        Ok(())
    }

    /// Hashtable checks its growth threshold before probing for a duplicate.
    /// Even an unsuccessful Add can invalidate an enumerator.
    pub fn prepare_insert(&mut self, h: Handle) -> Result<(), Error> {
        self.mutable_map(h)?.prepare_insert();
        Ok(())
    }

    /// Hashtable.Clone starts at the source version, then rebuilds buckets
    /// using the current number of keys as the initial capacity.
    pub fn clone_dictionary(&mut self, h: Handle) -> Result<Handle, Error> {
        let Object::Dictionary(d) = self.inspect(h)? else {
            return Err(Error::ExpectedDictionary);
        };
        let order = d.order();
        let version = d.version;
        if order == Order::Unordered {
            // Hashtable.Clone reinserts keys using their current hash. A key
            // changed through an alias can become reachable again on the copy.
            let pairs = d.entries.to_vec();
            let target = self.dictionary_with_comparer(order, d.comparer().clone());
            self.set_initial_capacity(target, pairs.len())?;
            self.mutable_map(target)?.version = version;
            for (key, value) in pairs {
                self.put(target, key, value)?;
            }
            return Ok(target);
        }
        let pairs = d
            .entries
            .iter()
            .enumerate()
            .map(|(i, pair)| (pair.clone(), d.entries.hash_at(i)))
            .collect::<Vec<_>>();
        let detached = d.ordered.as_ref().and_then(|state| state.lookup.clone());
        let target = self.dictionary_with_comparer(order, d.comparer().clone());
        self.set_initial_capacity(target, pairs.len())?;
        let copy = self.mutable_map(target)?;
        copy.version = version;
        for ((key, value), hash) in pairs {
            copy.prepare_insert();
            copy.insert(copy.entries.len(), key, value, hash);
        }
        if let Some(state) = copy.ordered.as_mut() {
            state.lookup = detached;
        }
        Ok(target)
    }

    fn map(&self, h: Handle) -> Result<&Dictionary, Error> {
        match self.inspect(h)? {
            Object::Dictionary(d) => Ok(d),
            _ => Err(Error::ExpectedDictionary),
        }
    }

    pub(super) fn put(&mut self, h: Handle, key: Value, value: Value) -> Result<(), Error> {
        let map = self.map(h)?;
        if map.invalid_ordered_capacity().is_some() {
            return Err(Error::InvalidArrayShape);
        }
        let positions = map.positions(self.key(&key));
        self.mutable_map(h)?.put(key, value, positions)
    }

    pub(super) fn delete(&mut self, h: Handle, key: &Value) -> Result<(), Error> {
        let probe = self.key(key);
        let source = self.map(h)?;
        let positions = source.positions(probe);
        let visible = if source.ordered.is_some() && positions.lookup.is_none() && probe.is_entry()
        {
            source
                .entries
                .iter()
                .position(|(k, _)| source.matches_key(probe, k))
        } else {
            positions.visible
        };
        let map = self.mutable_map(h)?;
        if let Some(i) = visible {
            if let Some(state) = map.ordered.as_mut()
                && state.lookup.is_none()
                && positions.lookup != visible
            {
                state.lookup = Some(map.entries.clone());
            }
            map.remove_at(i, positions.lookup)
        }
        Ok(())
    }

    pub fn insert_key(
        &mut self,
        h: Handle,
        index: usize,
        key: Value,
        value: Value,
    ) -> Result<(), Error> {
        self.session.validate(&key)?;
        self.session.validate(&value)?;
        if matches!(key, Value::Null | Value::AutomationNull) {
            return Err(Error::NullKey);
        }
        let probe = self.key(&key);
        let source = self.map(h)?;
        if source.invalid_ordered_capacity().is_some() {
            return Err(Error::InvalidArrayShape);
        }
        let hash = probe.fingerprint(source.comparer());
        let duplicate = source.lookup().position(probe, hash).is_some();
        let map = self.mutable_map(h)?;
        if index > map.entries.len() {
            return Err(Error::IndexOutOfBounds);
        }
        map.prepare_insert();
        if duplicate {
            return Err(Error::InvalidElementType);
        }
        map.insert(index, key, value, hash);
        Ok(())
    }

    // A changed hash separates the ordered list and the lookup table even
    // when the original key is still the same box.
    fn detached_slot(&mut self, h: Handle, index: usize) -> Result<(Option<usize>, u64), Error> {
        let map = self.map(h)?;
        let (key, _) = map.entries.get(index).ok_or(Error::IndexOutOfBounds)?;
        let probe = self.key(key);
        let cached = map.entries.hash_at(index);
        let hash = if probe.is_entry() {
            probe.fingerprint(map.comparer())
        } else {
            cached
        };
        if let Some(table) = map.detached() {
            return Ok((table.position(probe, hash), hash));
        }
        if hash != cached {
            let position = map.entries.position(probe, hash);
            let d = self.mutable_map(h)?;
            if let Some(state) = d.ordered.as_mut() {
                state.lookup = Some(d.entries.clone());
            }
            return Ok((position, hash));
        }
        Ok((None, hash))
    }

    /// Update the exact list slot, retaining its spelling and position. A
    /// caller may have inserted a DictionaryEntry using the backing ArrayList,
    /// so the corresponding hash-table key may not yet exist.
    pub fn set_key_at(&mut self, h: Handle, index: usize, value: Value) -> Result<(), Error> {
        self.session.validate(&value)?;
        let (lookup, hash) = self.detached_slot(h, index)?;
        let d = self.mutable_map(h)?;
        if d.order() != Order::Ordered {
            return Err(Error::ExpectedDictionary);
        }
        let (key, _) = d.entries.get(index).ok_or(Error::IndexOutOfBounds)?;
        if matches!(key, Value::AutomationNull) {
            return Err(Error::InvalidElementType);
        }
        if matches!(key, Value::Null) {
            return Err(Error::NullKey);
        }
        let key = key.clone();
        d.entries.replace(index, (key.clone(), value.clone()), hash);
        if let Some(boxes) = d.boxes_mut() {
            boxes[index] = None;
        }
        if let Some(table) = d.detached_mut() {
            if let Some(slot) = lookup {
                table.set_value(slot, value);
            } else {
                table.insert(table.len(), (key, value), hash);
            }
        }
        d.bump();
        Ok(())
    }

    pub fn remove_key_at(&mut self, h: Handle, index: usize) -> Result<(), Error> {
        let (lookup, _) = self.detached_slot(h, index)?;
        let d = self.mutable_map(h)?;
        if index >= d.entries.len() {
            return Err(Error::IndexOutOfBounds);
        }
        if d.entries[index].0 == Value::AutomationNull {
            return Err(Error::InvalidElementType);
        }
        d.remove_at(index, lookup);
        Ok(())
    }

    /// DictionaryEntry is a value type. Assignments unbox and copy both
    /// fields while retaining the identities of any referenced objects.
    pub fn copy_entry(&mut self, value: Value) -> Result<Value, Error> {
        if let Value::Object(h) = value
            && let Object::Entry(pair) = self.inspect(h)?
        {
            return self
                .entry(pair.0.clone(), pair.1.clone())
                .map(Value::Object);
        }
        Ok(value)
    }

    pub fn set_entry(&mut self, h: Handle, is_key: bool, value: Value) -> Result<(), Error> {
        self.session.validate(&value)?;
        let Object::Entry(pair) = &mut self.slot_mut(h)?.object else {
            return Err(Error::InvalidElementType);
        };
        if is_key {
            pair.0 = value;
        } else {
            pair.1 = value;
        }
        let pair = pair.as_ref().clone();
        let Some(mut owners) = self.session.entry_owners.remove(&h) else {
            return Ok(());
        };
        owners.retain(|&owner| {
            // One box can occur in stores with different comparison rules.
            let Ok(map) = self.map(owner) else {
                return false;
            };
            let hash = self.key(&pair.0).fingerprint(map.comparer());
            let Ok(d) = self.mutable_map(owner) else {
                return false;
            };
            let state = d.ordered.as_mut().expect("only ordered lists box entries");
            let Some(boxes) = state.boxes.as_ref() else {
                return false;
            };
            let mut found = false;
            for (i, slot) in boxes.iter().enumerate() {
                if *slot != Some(h) {
                    continue;
                }
                // Mutating a box neither replaces the ArrayList element nor
                // invalidates enumerators. Its hash-table twin is unchanged.
                state.lookup.get_or_insert_with(|| d.entries.clone());
                d.entries.replace(i, pair.clone(), hash);
                found = true;
            }
            found
        });
        if !owners.is_empty() {
            self.session.entry_owners.insert(h, owners);
        }
        Ok(())
    }

    pub fn list(&mut self, items: Vec<Value>) -> Result<Handle, Error> {
        for item in &items {
            self.session.validate(item)?;
        }
        Ok(self.allocate(Object::List(Box::new(List {
            data: ListData::Owned {
                capacity: items.len(),
                items,
                version: 0,
            },
        }))))
    }

    pub fn list_range(&mut self, h: Handle, offset: usize, count: usize) -> Result<Handle, Error> {
        if offset.checked_add(count).ok_or(Error::IndexOutOfBounds)? > self.list_count(h)? {
            return Err(Error::IndexOutOfBounds);
        }
        let version = self.list_version(h)?;
        Ok(self.allocate(Object::List(Box::new(List {
            data: ListData::Range {
                parent: h,
                offset,
                count,
                version,
            },
        }))))
    }

    // Walk nested ranges iteratively. Mutating a range advances its parents,
    // while all unrelated ranges sharing that base become invalid.
    fn list_info(&self, mut h: Handle) -> Result<ListInfo, Error> {
        let mut start = 0;
        let mut extent = None;
        let mut expected = None;
        loop {
            let (len, cap, version) = match self.inspect(h)? {
                Object::View(view) if view.kind == ViewKind::Entries => {
                    let Object::Dictionary(d) = self.inspect(view.dictionary)? else {
                        return Err(Error::ExpectedDictionary);
                    };
                    (
                        d.entries.len(),
                        d.ordered.as_ref().map_or(d.entries.len(), |s| s.capacity),
                        d.version(),
                    )
                }
                Object::List(list) => match &list.data {
                    ListData::Owned {
                        items,
                        capacity,
                        version,
                    } => (items.len(), *capacity, *version),
                    ListData::Range {
                        parent,
                        offset,
                        count,
                        version,
                    } => {
                        if expected.is_some_and(|v| v != *version) {
                            return Err(Error::InvalidRange);
                        }
                        expected = Some(*version);
                        extent.get_or_insert(*count);
                        start += offset;
                        h = *parent;
                        continue;
                    }
                },
                _ => return Err(Error::InvalidElementType),
            };
            if expected.is_some_and(|v| v != version) {
                return Err(Error::InvalidRange);
            }
            return Ok(ListInfo {
                root: h,
                start,
                len: extent.unwrap_or(len),
                capacity: cap,
                version,
            });
        }
    }

    /// ArrayList.Range exposes the underlying SyncRoot and capacity even
    /// after a change to the parent has invalidated indexed access.
    pub fn list_root(&self, mut h: Handle) -> Result<Handle, Error> {
        loop {
            match self.inspect(h)? {
                Object::List(list) => match &list.data {
                    ListData::Range { parent, .. } => h = *parent,
                    ListData::Owned { .. } => return Ok(h),
                },
                Object::View(v) if v.kind == ViewKind::Entries => return Ok(h),
                _ => return Err(Error::InvalidElementType),
            }
        }
    }

    /// GetRange and GetEnumerator validate their arguments against a
    /// range's recorded bounds before testing the parent's version.
    pub fn list_window_count(&self, h: Handle) -> Result<usize, Error> {
        if let Object::List(list) = self.inspect(h)?
            && let ListData::Range { count, .. } = list.data
        {
            return Ok(count);
        }
        self.list_count(h)
    }

    /// A range clone owns a shallow copy of the entire backing ArrayList,
    /// preserving the range's absolute offset and exposing that copy via SyncRoot.
    pub fn clone_list(&mut self, h: Handle) -> Result<Handle, Error> {
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        let items = self.list_boxes(root)?;
        let cloned = self.list(items)?;
        if root == h {
            Ok(cloned)
        } else {
            self.list_range(cloned, start, len)
        }
    }

    /// Copy the validated cursor state, including its original version. A
    /// shortened source invalidates MoveNext and Reset but not Clone or Current.
    pub fn clone_enumerator(&mut self, h: Handle) -> Result<Handle, Error> {
        let Object::Enumerator(state) = self.inspect(h)? else {
            return Err(Error::InvalidElementType);
        };
        Ok(self.allocate(Object::Enumerator(state.clone())))
    }

    pub fn list_count(&self, h: Handle) -> Result<usize, Error> {
        Ok(self.list_info(h)?.len)
    }
    pub fn list_capacity(&self, h: Handle) -> Result<usize, Error> {
        Ok(self.list_info(self.list_root(h)?)?.capacity)
    }
    pub fn list_version(&self, h: Handle) -> Result<u64, Error> {
        Ok(self.list_info(h)?.version)
    }

    pub fn set_list_capacity(&mut self, h: Handle, capacity: usize) -> Result<(), Error> {
        let ListInfo { root, len, .. } = self.list_info(h)?;
        if capacity < len {
            return Err(Error::IndexOutOfBounds);
        }
        if root != h {
            return Ok(());
        }
        // Store the CLR capacity separately from Rust allocation. Changing
        // capacity is observable but does not mutate or invalidate a range.
        let slot = match &mut self.slot_mut(h)?.object {
            Object::List(list) => match &mut list.data {
                ListData::Owned { capacity, .. } => capacity,
                _ => unreachable!(),
            },
            Object::View(v) => {
                let dictionary = v.dictionary;
                let owner = self.map_owner(dictionary)?;
                &mut self
                    .mutable_map(owner)?
                    .ordered
                    .as_mut()
                    .ok_or(Error::ExpectedDictionary)?
                    .capacity
            }
            _ => unreachable!(),
        };
        if *slot != capacity {
            *slot = if capacity == 0 { 4 } else { capacity };
        }
        Ok(())
    }

    pub fn list_item(&mut self, h: Handle, index: usize) -> Result<Value, Error> {
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        if index >= len {
            return Err(Error::IndexOutOfBounds);
        }
        match self.inspect(root)? {
            Object::List(list) => match &list.data {
                ListData::Owned { items, .. } => Ok(items[start + index].clone()),
                _ => unreachable!(),
            },
            Object::View(v) => {
                let Object::Dictionary(d) = self.inspect(v.dictionary)? else {
                    return Err(Error::ExpectedDictionary);
                };
                let owner = v.dictionary;
                let i = start + index;
                if let Some(handle) = d
                    .ordered
                    .as_ref()
                    .and_then(|state| state.boxes.as_ref())
                    .and_then(|slots| slots[i])
                {
                    return Ok(Value::Object(handle));
                }
                let (k, v) = d.entries[i].clone();
                if k == Value::AutomationNull {
                    return Ok(v);
                }
                let boxed = self.entry(k, v)?;
                let d = self.mutable_map(owner)?;
                if let Some(state) = d.ordered.as_mut() {
                    state
                        .boxes
                        .get_or_insert_with(|| vec![None; d.entries.len()])[i] = Some(boxed);
                    self.session.entry_owners.insert(boxed, vec![owner]);
                }
                Ok(Value::Object(boxed))
            }
            _ => unreachable!(),
        }
    }

    /// ArrayList.Clone, CopyTo, ToArray and range operations transfer the
    /// existing boxed objects. Ordinary enumeration can use list_items to
    /// obtain value snapshots without allocating persistent boxes.
    pub fn list_boxes(&mut self, h: Handle) -> Result<Vec<Value>, Error> {
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        (start..start + len)
            .map(|i| self.list_item(root, i))
            .collect()
    }

    /// Compare a list or range without materializing its contents. Ordered
    /// lists store key/value pairs inline, so a search never needs to box
    /// each entry. The shared borrow keeps the window valid for the iterator.
    pub fn list_matches<'a>(
        &'a self,
        h: Handle,
        query: &'a Value,
    ) -> Result<impl DoubleEndedIterator<Item = bool> + ExactSizeIterator + 'a, Error> {
        enum Slice<'a> {
            Values(&'a [Value]),
            Entries(&'a [(Value, Value)]),
        }
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        let slice = match self.inspect(root)? {
            Object::List(list) if let ListData::Owned { items, .. } = &list.data => {
                Slice::Values(items)
            }
            Object::View(view) if let Object::Dictionary(d) = self.inspect(view.dictionary)? => {
                Slice::Entries(&d.entries)
            }
            _ => return Err(Error::ExpectedDictionary),
        };
        let entry = match query {
            Value::Object(h) if let Object::Entry(pair) = self.inspect(*h)? => Some(pair.as_ref()),
            _ => None,
        };
        Ok((start..start + len).map(move |i| match slice {
            Slice::Values(items) => self.equals(&items[i], query),
            Slice::Entries(pairs) => {
                let (k, v) = &pairs[i];
                if *k == Value::AutomationNull {
                    self.equals(v, query)
                } else {
                    entry.is_some_and(|(key, value)| self.equals(k, key) && self.equals(v, value))
                }
            }
        }))
    }

    pub fn list_items(&mut self, h: Handle) -> Result<Vec<Value>, Error> {
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        match self.inspect(root)? {
            Object::List(list) => match &list.data {
                ListData::Owned { items, .. } => Ok(items[start..start + len].to_vec()),
                _ => unreachable!(),
            },
            Object::View(v) => {
                let Object::Dictionary(d) = self.inspect(v.dictionary)? else {
                    return Err(Error::ExpectedDictionary);
                };
                let pairs = d.entries[start..start + len].to_vec();
                pairs
                    .into_iter()
                    .map(|(k, v)| {
                        if k == Value::AutomationNull {
                            Ok(v)
                        } else {
                            self.entry(k, v).map(Value::Object)
                        }
                    })
                    .collect()
            }
            _ => unreachable!(),
        }
    }

    pub fn splice_list(
        &mut self,
        h: Handle,
        offset: usize,
        removed: usize,
        items: Vec<Value>,
    ) -> Result<(), Error> {
        for item in &items {
            self.session.validate(item)?;
        }
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        if offset.checked_add(removed).is_none_or(|end| end > len) {
            return Err(Error::IndexOutOfBounds);
        }
        let start = start + offset;
        let new_len = items.len();
        if let Object::View(v) = self.inspect(root)? {
            let dictionary = v.dictionary;
            let owner = self.map_owner(dictionary)?;
            // Reject invalid views before installing any reverse edges.
            if self.mutable_map(owner)?.order() != Order::Ordered {
                return Err(Error::ExpectedDictionary);
            }
            let comparer = self.map(owner)?.comparer().clone();
            let mut incoming = Vec::with_capacity(new_len);
            let mut pairs = Vec::with_capacity(new_len);
            for item in items {
                if let Value::Object(h) = item
                    && let Ok(Object::Entry(pair)) = self.inspect(h)
                {
                    pairs.push((
                        pair.as_ref().clone(),
                        self.key(&pair.0).fingerprint(&comparer),
                    ));
                    incoming.push(Some(h));
                    let owners = self.session.entry_owners.entry(h).or_default();
                    if !owners.contains(&owner) {
                        owners.push(owner);
                    }
                } else {
                    // An arbitrary object inserted into the exposed ArrayList
                    // is not a dictionary entry. Real keys cannot be AutomationNull.
                    pairs.push((
                        (Value::AutomationNull, item),
                        self.key(&Value::AutomationNull).fingerprint(&comparer),
                    ));
                    incoming.push(None);
                }
            }
            let d = self.mutable_map(owner)?;
            let state = d.ordered.as_mut().ok_or(Error::ExpectedDictionary)?;
            state.lookup.get_or_insert_with(|| d.entries.clone());
            if state.boxes.is_some() || incoming.iter().any(Option::is_some) {
                let boxes = state
                    .boxes
                    .get_or_insert_with(|| vec![None; d.entries.len()]);
                boxes.splice(start..start + removed, incoming);
            }
            d.entries.splice(start..start + removed, pairs);
            d.bump();
        } else if let Object::List(list) = &mut self.slot_mut(root)?.object
            && let ListData::Owned {
                items: base,
                capacity,
                version,
            } = &mut list.data
        {
            base.splice(start..start + removed, items);
            grow(capacity, base.len());
            *version = version.wrapping_add(1);
        }
        let new_version = self.list_version(root)?;
        let mut current = h;
        while current != root {
            let Object::List(list) = &mut self.slot_mut(current)?.object else {
                unreachable!()
            };
            let ListData::Range {
                parent,
                count,
                version: v,
                ..
            } = &mut list.data
            else {
                unreachable!()
            };
            *count = *count - removed + new_len;
            *v = new_version;
            current = *parent;
        }
        Ok(())
    }
}

impl DictionaryComparer {
    fn account(&self, usage: &mut crate::HeapUsage) {
        if let Self::Culture(c) = self
            && usage.unique(c)
        {
            c.source.account(usage);
            c.collator.account(usage);
        }
    }
}

impl Dictionary {
    pub(super) fn account(&self, usage: &mut crate::HeapUsage) {
        self.entries.account(usage);
        if let Some(state) = &self.ordered {
            usage.boxed(state.as_ref());
            if let Some(table) = &state.lookup {
                table.account(usage);
            }
            if let Some(boxes) = &state.boxes {
                usage.add_items::<Option<Handle>>(boxes.capacity());
            }
        }
    }

    /// New storage for [Frame::clone_dictionary]. The visible entries are
    /// reinserted, the detached lookup is cloned, and payloads stay shared.
    /// Mutable keys that have become duplicates can reduce the target size.
    pub fn clone_heap_bytes(&self) -> usize {
        let mut bytes = crate::Session::slot_bytes().saturating_add(self.entries.rebuild_bytes());
        if let Some(state) = &self.ordered {
            bytes = bytes.saturating_add(size_of::<Ordered>());
            if let Some(table) = &state.lookup {
                bytes = bytes.saturating_add(table.clone_bytes());
            }
        }
        bytes
    }

    /// Replacing the spelling of an existing key detaches the ordered
    /// dictionary's first-spelling lookup from its visible entry list.
    pub fn replacement_heap_growth(&self, key: Key<'_>) -> usize {
        if self.ordered.is_none() {
            return 0;
        }
        let positions = self.positions(key);
        let Some(slot) = positions.lookup else {
            return 0;
        };
        let mut bytes = if self.detached().is_none()
            && (self.entries[slot].0 != *key.value || positions.visible != Some(slot))
        {
            self.entries.clone_bytes()
        } else {
            0
        };
        if let Some(i) = positions.visible
            && matches!(key.value, Value::Object(_))
        {
            bytes = bytes.saturating_add(self.entries.splice_growth(i..i + 1, 1, Some(0), false));
        }
        bytes
    }

    /// Additional storage needed to insert a new scalar key without
    /// counting key and value payloads that can already be live elsewhere.
    pub fn insertion_heap_growth(&self) -> usize {
        self.key_insertion_heap_growth(false)
    }

    /// Object keys promote a small map to indexed lookup immediately.
    pub fn key_insertion_heap_growth(&self, object_key: bool) -> usize {
        let required = self.entries.len().saturating_add(1);
        let mut bytes = self.entries.growth(required, object_key);
        if let Some(state) = &self.ordered {
            if let Some(table) = &state.lookup {
                bytes =
                    bytes.saturating_add(table.growth(table.len().saturating_add(1), object_key));
            }
            if let Some(boxes) = &state.boxes {
                bytes = bytes.saturating_add(crate::HeapUsage::vec_growth::<Option<Handle>>(
                    boxes.capacity(),
                    required,
                ));
            }
        }
        bytes
    }
}

impl List {
    pub(super) fn account(&self, usage: &mut crate::HeapUsage) {
        if let ListData::Owned { items, .. } = &self.data {
            usage.add_items::<Value>(items.capacity());
            usage.values(items);
        }
    }
}

impl Frame<'_> {
    /// Persistent boxing cost of [Self::list_boxes]. Ranges only touch
    /// entries in their own window, but the first box needs a full table.
    pub fn list_box_growth_bytes(&self, h: Handle) -> Result<usize, Error> {
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        self.box_indices_growth(root, start..start + len)
    }

    pub fn list_item_growth_bytes(&self, h: Handle, index: usize) -> Result<usize, Error> {
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        if index >= len {
            return Err(Error::IndexOutOfBounds);
        }
        self.box_indices_growth(root, std::iter::once(start + index))
    }

    /// Reading a repeated index boxes that slot only once.
    pub fn list_slice_growth_bytes(&self, h: Handle, indices: &[usize]) -> Result<usize, Error> {
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        if indices.iter().any(|&i| i >= len) {
            return Err(Error::IndexOutOfBounds);
        }
        let mut seen = std::collections::HashSet::new();
        self.box_indices_growth(
            root,
            indices
                .iter()
                .filter_map(|&i| seen.insert(i).then_some(start + i)),
        )
    }

    fn box_indices_growth(
        &self,
        root: Handle,
        indices: impl Iterator<Item = usize>,
    ) -> Result<usize, Error> {
        let Object::View(v) = self.inspect(root)? else {
            return Ok(0);
        };
        let map = self.map(v.dictionary)?;
        let boxes = map
            .ordered
            .as_ref()
            .and_then(|state| state.boxes.as_deref());
        let count = indices
            .filter(|&i| {
                map.entries[i].0 != Value::AutomationNull
                    && boxes.is_none_or(|slots| slots[i].is_none())
            })
            .count();
        let each = crate::Session::slot_bytes()
            + size_of::<(Value, Value)>()
            + size_of::<(Handle, Vec<Handle>)>()
            + size_of::<Handle>();
        let mut bytes = count.saturating_mul(each);
        if count != 0 && boxes.is_none() {
            bytes = bytes.saturating_add(
                map.entries
                    .len()
                    .saturating_mul(size_of::<Option<Handle>>()),
            );
        }
        Ok(bytes)
    }

    /// Mutable DictionaryEntry keys can move away from their cached hash,
    /// forcing the ordered list and lookup apart on a positional edit.
    pub fn dictionary_index_heap_growth(
        &self,
        h: Handle,
        index: usize,
        write: bool,
    ) -> Result<usize, Error> {
        let map = self.map(h)?;
        let (key, _) = map.entries.get(index).ok_or(Error::IndexOutOfBounds)?;
        let probe = self.key(key);
        let cached = map.entries.hash_at(index);
        let hash = if probe.is_entry() {
            probe.fingerprint(map.comparer())
        } else {
            cached
        };
        let cloned = map.detached().is_none();
        if cloned && cached == hash {
            return Ok(0);
        }
        let table = map.lookup();
        let mut bytes = if cloned { table.clone_bytes() } else { 0 };
        if write && table.position(probe, hash).is_none() {
            bytes = bytes.saturating_add(table.splice_growth(
                table.len()..table.len(),
                1,
                matches!(key, Value::Object(_)).then_some(0),
                cloned,
            ));
        }
        Ok(bytes)
    }

    pub fn removal_heap_growth(&self, h: Handle, key: &Value) -> Result<usize, Error> {
        let map = self.map(h)?;
        let probe = self.key(key);
        if map.ordered.is_none() || map.detached().is_some() || !probe.is_entry() {
            return Ok(0);
        }
        let positions = map.positions(probe);
        let visible = map
            .entries
            .iter()
            .position(|(k, _)| map.matches_key(probe, k));
        Ok(if visible.is_some() && visible != positions.lookup {
            map.entries.clone_bytes()
        } else {
            0
        })
    }

    /// An alias can update the same entry in multiple ordered lists.
    pub fn entry_write_growth(
        &self,
        h: Handle,
        is_key: bool,
        value: &Value,
    ) -> Result<usize, Error> {
        let mut bytes = 0usize;
        if let Some(owners) = self.session.entry_owners.get(&h) {
            for &owner in owners {
                let Ok(map) = self.map(owner) else { continue };
                let Some(boxes) = map.ordered.as_ref().and_then(|state| state.boxes.as_ref())
                else {
                    continue;
                };
                let Some(i) = boxes.iter().position(|slot| *slot == Some(h)) else {
                    continue;
                };
                if map.detached().is_none() {
                    bytes = bytes.saturating_add(map.entries.clone_bytes());
                }
                if is_key && matches!(value, Value::Object(_)) {
                    bytes = bytes.saturating_add(map.entries.splice_growth(
                        i..i + 1,
                        1,
                        Some(0),
                        false,
                    ));
                }
            }
        }
        Ok(bytes)
    }

    /// Project a splice through the entire backing list, including persistent
    /// reverse edges from incoming boxes and the ordered map's lookup copy.
    pub fn list_splice_growth_bytes(
        &self,
        h: Handle,
        offset: usize,
        removed: usize,
        incoming: &[Value],
    ) -> Result<usize, Error> {
        use crate::HeapUsage;
        let ListInfo {
            root, start, len, ..
        } = self.list_info(h)?;
        if offset.checked_add(removed).is_none_or(|end| end > len) {
            return Err(Error::IndexOutOfBounds);
        }
        let start = start + offset;
        let required = self
            .list_count(root)?
            .saturating_sub(removed)
            .saturating_add(incoming.len());
        match self.inspect(root)? {
            Object::List(list) => match &list.data {
                ListData::Owned { items, .. } => {
                    Ok(HeapUsage::vec_growth::<Value>(items.capacity(), required))
                }
                ListData::Range { .. } => unreachable!("list_info returns an owning list"),
            },
            Object::View(v) if v.kind == ViewKind::Entries => {
                let owner = self.map_owner(v.dictionary)?;
                let map = self.map(owner)?;
                let state = map.ordered.as_ref().ok_or(Error::ExpectedDictionary)?;
                let mut bytes = if state.lookup.is_none() {
                    map.entries.clone_bytes()
                } else {
                    0
                };
                let mut seen = std::collections::HashSet::new();
                let mut first_object = None;
                for (i, item) in incoming.iter().enumerate() {
                    let Value::Object(h) = item else { continue };
                    let Object::Entry(pair) = self.inspect(*h)? else {
                        continue;
                    };
                    if !seen.insert(*h) {
                        continue;
                    }
                    if matches!(pair.0, Value::Object(_)) {
                        first_object.get_or_insert(i);
                    }
                    let owners = self.session.entry_owners.get(h);
                    if owners.is_some_and(|v| v.contains(&owner)) {
                        continue;
                    }
                    if owners.is_none() {
                        bytes = bytes.saturating_add(size_of::<(Handle, Vec<Handle>)>());
                    }
                    bytes = bytes.saturating_add(HeapUsage::vec_growth::<Handle>(
                        owners.map_or(0, Vec::capacity),
                        owners.map_or(0, Vec::len) + 1,
                    ));
                }
                bytes = bytes.saturating_add(map.entries.splice_growth(
                    start..start + removed,
                    incoming.len(),
                    first_object,
                    false,
                ));
                if state.boxes.is_some() || !seen.is_empty() {
                    let capacity = state.boxes.as_ref().map_or_else(
                        || {
                            bytes = bytes.saturating_add(
                                map.entries
                                    .len()
                                    .saturating_mul(size_of::<Option<Handle>>()),
                            );
                            map.entries.len()
                        },
                        Vec::capacity,
                    );
                    bytes = bytes.saturating_add(HeapUsage::vec_growth::<Option<Handle>>(
                        capacity, required,
                    ));
                }
                Ok(bytes)
            }
            _ => Err(Error::InvalidElementType),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;

    fn metadata(frame: &Frame<'_>, h: Handle) -> (usize, u64) {
        let Object::Dictionary(d) = frame.inspect(h).unwrap() else {
            panic!()
        };
        (d.hash_size(), d.version())
    }

    #[test]
    fn hashtable_literal_and_clone_metadata() {
        // Values read from SerializationInfo via PowerShell 7.7.1.
        for (len, size, version) in [
            (0, 3, 0),
            (2, 3, 2),
            (3, 7, 3),
            (6, 11, 6),
            (8, 23, 9),
            (9, 17, 9),
            (17, 47, 18),
            (21, 59, 22),
        ] {
            let mut session = Session::default();
            let mut frame = session.frame();
            let h = frame.dictionary(Order::Unordered);
            frame.set_initial_capacity(h, len).unwrap();
            for i in 0..len {
                frame
                    .set_key(h, Value::Int32(i as i32), Value::Null)
                    .unwrap();
            }
            assert_eq!(metadata(&frame, h), (size, version));
            let clone = frame.clone_dictionary(h).unwrap();
            assert_eq!(metadata(&frame, clone), (size, version * 2));
        }
    }

    #[test]
    fn hashtable_growth_is_observable_even_on_overwrite_and_failed_add() {
        let mut session = Session::default();
        let mut frame = session.frame();
        let h = frame.dictionary(Order::Unordered);
        frame.set(h, "a", Value::Null).unwrap();
        frame.set(h, "b", Value::Null).unwrap();
        assert_eq!(metadata(&frame, h), (3, 2));
        let clone = frame.clone_dictionary(h).unwrap();
        frame.prepare_insert(clone).unwrap();
        assert_eq!(metadata(&frame, clone), (7, 5));
        frame.set(h, "A", Value::Null).unwrap();
        assert_eq!(metadata(&frame, h), (7, 4));
        frame.remove(h, "b").unwrap();
        frame.remove(h, "b").unwrap();
        assert_eq!(metadata(&frame, h), (7, 5));
        frame.clear(h).unwrap();
        frame.clear(h).unwrap();
        assert_eq!(metadata(&frame, h), (7, 6));
        let clone = frame.clone_dictionary(h).unwrap();
        assert_eq!(metadata(&frame, clone), (3, 6));
        for n in 1..=27 {
            frame.set_key(h, Value::Int32(n), Value::Null).unwrap();
        }
        assert_eq!(metadata(&frame, h), (89, 36));
    }
}
