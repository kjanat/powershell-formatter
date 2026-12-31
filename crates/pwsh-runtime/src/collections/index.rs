//! Borrowed dictionary probes. A bucket contains positions, never copies of
//! keys or untraced handles. Equality always resolves hash collisions.
use super::DictionaryComparer;
use super::Key;
use super::Object;
use super::Text;
use super::Value;
use super::chars;
use super::units;
use hashbrown::HashTable;
use std::hash::BuildHasher;
use std::hash::Hash;
use std::hash::Hasher;
use std::hash::RandomState;
use std::ops::Deref;
use std::ops::Range;
use std::sync::LazyLock;

// The same key can move between an ordered list and its detached lookup
// table. Both stores use the same process-local hash builder.
static STATE: LazyLock<RandomState> = LazyLock::new(RandomState::new);

fn units_hash(units: impl Iterator<Item = u32>) -> u64 {
    let mut hash = STATE.build_hasher();
    for unit in units {
        hash.write_u32(unit);
    }
    hash.finish()
}

impl DictionaryComparer {
    fn text_hash(&self, key: Text<'_>) -> u64 {
        if let Self::Culture(c) = self {
            return STATE.hash_one(c.collator.sort_key(&key.utf16()));
        }
        let insensitive = matches!(self, Self::OrdinalIgnoreCase);
        match key {
            Text::Utf8(s) => units_hash(chars(s, insensitive)),
            Text::Utf16(s) => units_hash(units(s, insensitive)),
        }
    }
}

impl<'a> Key<'a> {
    /// CLR DictionaryEntry.GetHashCode follows the first non-null field,
    /// even for nested boxes. A cycle has no terminal field.
    pub fn entry_hash_field(self) -> Option<&'a Value> {
        let mut current = self.value;
        let mut seen = std::collections::HashSet::new();
        while let Value::Object(h) = current
            && let Ok(Object::Entry(pair)) = self.session.inspect(*h)
        {
            current = if pair.0 == Value::Null {
                &pair.1
            } else {
                &pair.0
            };
            if matches!(current, Value::Object(_)) && !seen.insert(*h) {
                return None;
            }
        }
        Some(current)
    }

    /// The table stores the fingerprint computed at insertion. A probe
    /// hashes the current field, even when it aliases a stored mutable box.
    pub(super) fn fingerprint(self, comparer: &DictionaryComparer) -> u64 {
        if self.is_entry() {
            let Some(field) = self.entry_hash_field() else {
                return STATE.hash_one("cyclic DictionaryEntry");
            };
            // Only top-level dictionary keys use the configured comparer.
            let hash = self.leaf_hash(field, &DictionaryComparer::Default);
            return STATE.hash_one((std::mem::discriminant(self.value), hash));
        }
        self.leaf_hash(self.value, comparer)
    }

    fn leaf_hash(self, value: &Value, comparer: &DictionaryComparer) -> u64 {
        // Both the inline null-context representation and a boxed
        // context hash by state. Equality checks payload identity.
        if let Value::Object(h) = value
            && let Ok(Object::Context(ctx)) = self.session.inspect(*h)
        {
            return fingerprint(&Value::StreamingContext(ctx.state), comparer);
        }
        if let Value::Object(h) = value
            && let Ok(Object::Field(field)) = self.session.inspect(*h)
        {
            return STATE.hash_one((&field.name, &field.declared));
        }
        fingerprint(value, comparer)
    }
}

fn fingerprint(value: &Value, comparer: &DictionaryComparer) -> u64 {
    let mut hash = STATE.build_hasher();
    std::mem::discriminant(value).hash(&mut hash);
    match value {
        Value::String(s) => return comparer.text_hash(Text::Utf8(s)),
        Value::Utf16(s) => return comparer.text_hash(Text::Utf16(s)),
        Value::Object(h) => h.hash(&mut hash),
        Value::Single(f) => {
            let bits = if f.is_nan() {
                f32::NAN.to_bits()
            } else if *f == 0.0 {
                0
            } else {
                f.to_bits()
            };
            bits.hash(&mut hash);
        }
        Value::Double(f) => {
            let bits = if f.is_nan() {
                f64::NAN.to_bits()
            } else if *f == 0.0 {
                0
            } else {
                f.to_bits()
            };
            bits.hash(&mut hash);
        }
        Value::BigInteger(n) => n.hash(&mut hash),
        Value::Decimal(d) => d.normalized().hash(&mut hash),
        Value::DateTime(t) => t.ticks().hash(&mut hash),
        Value::Int32(n) | Value::DateOnly(n) => n.hash(&mut hash),
        Value::StreamingContext(n) => n.hash(&mut hash),
        Value::Int64(n) | Value::TimeOnly(n) | Value::TimeSpan(n) => n.hash(&mut hash),
        Value::Int16(n) => n.hash(&mut hash),
        Value::UInt16(n) | Value::Char(n) => n.hash(&mut hash),
        Value::UInt32(n) => n.hash(&mut hash),
        Value::UInt64(n) => n.hash(&mut hash),
        Value::SByte(n) => n.hash(&mut hash),
        Value::Byte(n) => n.hash(&mut hash),
        Value::Boolean(b) => b.hash(&mut hash),
        Value::Rune(c) => c.hash(&mut hash),
        Value::Culture(c) => c.hash(&mut hash),
        Value::CultureComponent(c) => c.hash(&mut hash),
        Value::Metadata(m) => m.hash(&mut hash),
        Value::Type(t) => t.hash(&mut hash),
        Value::TypeSignature(t) => t.hash(&mut hash),
        Value::Comparer(c) => c.hash(&mut hash),
        Value::Enum(v) => v.hash(&mut hash),
        Value::Null | Value::AutomationNull | Value::NullString => {}
    }
    hash.finish()
}

const LINEAR_LIMIT: usize = 8;
type Pair = (Value, Value);

/// Entries and their index move together when a detached store is created.
/// Keep pairs contiguous for enumeration and GC. Read-only slice access
/// prevents replacing a key without maintaining the index.
#[derive(Clone, Debug)]
pub(crate) struct Entries {
    comparer: DictionaryComparer,
    pairs: Vec<Pair>,
    hashes: Vec<u64>,
    positions: HashTable<usize>,
}

impl Entries {
    pub(super) fn account(&self, usage: &mut crate::HeapUsage) {
        usage.boxed(self);
        usage.add_items::<Pair>(self.pairs.capacity());
        usage.add_items::<u64>(self.hashes.capacity());
        usage.add_bytes(self.positions.allocation_size());
        self.comparer.account(usage);
        for (key, value) in &self.pairs {
            usage.value(key);
            usage.value(value);
        }
    }

    // Cloning a Vec keeps the initialized elements. HashTable::clone
    // preserves the buckets. All Rc contents remain shared.
    pub(super) fn clone_bytes(&self) -> usize {
        size_of::<Self>()
            .saturating_add(size_of_val(&self.pairs[..]))
            .saturating_add(size_of_val(&self.hashes[..]))
            .saturating_add(self.positions.allocation_size())
    }

    // Frame::clone_dictionary reinserts entries one at a time. Vec growth
    // starts from the number of entries at promotion for the hash buffer.
    pub(super) fn rebuild_bytes(&self) -> usize {
        let first_object = self
            .iter()
            .take(LINEAR_LIMIT)
            .position(|(key, _)| matches!(key, Value::Object(_)));
        let empty = Self::new(self.comparer.clone());
        size_of::<Self>().saturating_add(empty.splice_growth(0..0, self.len(), first_object, false))
    }

    fn positions_bytes(required: usize) -> usize {
        // Hashbrown reserves one empty bucket in eight. Each position
        // has one control byte plus a platform-dependent trailing group.
        // Get that fixed overhead from a tiny table, never by allocating
        // a speculative index proportional to the requested count.
        static GROUP: LazyLock<usize> = LazyLock::new(|| {
            HashTable::<usize>::with_capacity(1).allocation_size() - 4 * (size_of::<usize>() + 1)
        });
        let buckets = required
            .saturating_mul(8)
            .div_ceil(7)
            .max(4)
            .checked_next_power_of_two()
            .unwrap_or(usize::MAX);
        buckets
            .saturating_mul(size_of::<usize>() + 1)
            .saturating_add(*GROUP)
    }

    pub(super) fn growth(&self, required: usize, object_key: bool) -> usize {
        self.splice_growth(
            self.len()..self.len(),
            required - self.len(),
            object_key.then_some(0),
            false,
        )
    }

    /// Mirror splice's three storage paths. Appends push individual pairs,
    /// same-size edits replace in place and other edits splice the vectors.
    /// The detached table's Vec clones start at length, not spare capacity.
    pub(super) fn splice_growth(
        &self,
        range: Range<usize>,
        added: usize,
        first_object: Option<usize>,
        after_clone: bool,
    ) -> usize {
        use crate::HeapUsage;
        let required = self.len().saturating_sub(range.len()).saturating_add(added);
        let append = range.start == self.len();
        fn capacity<T>(mut current: usize, required: usize, append: bool) -> usize {
            if append {
                while current < required {
                    current = HeapUsage::grown_capacity::<T>(current, current + 1);
                }
                current
            } else {
                HeapUsage::grown_capacity::<T>(current, required)
            }
        }
        let pairs = if after_clone {
            self.len()
        } else {
            self.pairs.capacity()
        };
        let hashes = if after_clone {
            self.hashes.len()
        } else {
            self.hashes.capacity()
        };
        let mut bytes =
            (capacity::<Pair>(pairs, required, append) - pairs).saturating_mul(size_of::<Pair>());
        let mut initial = hashes;
        let mut indexed = required;
        if self.positions.is_empty() {
            let at = if append {
                if first_object.is_none() && required <= LINEAR_LIMIT {
                    return bytes;
                }
                first_object
                    .map_or(LINEAR_LIMIT, |i| self.len() + i)
                    .min(LINEAR_LIMIT)
            } else {
                if range.len() == added && first_object.is_none() {
                    return bytes;
                }
                self.len()
            };
            initial = HeapUsage::grown_capacity::<u64>(hashes, at);
            indexed = indexed.max(at.saturating_add(1));
        }
        bytes = bytes.saturating_add(
            (capacity::<u64>(initial, required, append) - hashes).saturating_mul(size_of::<u64>()),
        );
        if indexed > self.positions.capacity() {
            bytes = bytes.saturating_add(
                Self::positions_bytes(indexed).saturating_sub(self.positions.allocation_size()),
            );
        }
        bytes
    }

    pub(super) fn comparer(&self) -> &DictionaryComparer {
        &self.comparer
    }

    pub(super) fn new(comparer: DictionaryComparer) -> Self {
        Self {
            comparer,
            pairs: Vec::new(),
            hashes: Vec::new(),
            positions: HashTable::new(),
        }
    }
}

impl Deref for Entries {
    type Target = [Pair];
    fn deref(&self) -> &[Pair] {
        &self.pairs
    }
}

impl Entries {
    fn find(&self, hash: u64, matches: impl Fn(&Value) -> bool) -> Option<usize> {
        // List edits can introduce duplicate keys. Preserve first-match
        // semantics independently of hash table layout and rehashing.
        self.positions
            .iter_hash(hash)
            .copied()
            .filter(|&i| self.hashes[i] == hash && matches(&self.pairs[i].0))
            .min()
    }

    pub(super) fn position(&self, key: Key<'_>, hash: u64) -> Option<usize> {
        if self.positions.is_empty() {
            return self
                .pairs
                .iter()
                .position(|(stored, _)| self.comparer.matches(key, stored));
        }
        self.find(hash, |stored| self.comparer.matches(key, stored))
    }

    pub(crate) fn get_name(&self, name: &str) -> Option<&Value> {
        if self.positions.is_empty() {
            return self
                .pairs
                .iter()
                .find(|(key, _)| self.comparer.matches_name(key, name))
                .map(|(_, value)| value);
        }
        self.find(self.comparer.text_hash(Text::Utf8(name)), |stored| {
            self.comparer.matches_name(stored, name)
        })
        .map(|i| &self.pairs[i].1)
    }

    pub(crate) fn get_pair(&self, key: Key<'_>) -> Option<&Pair> {
        if self.positions.is_empty() {
            return self
                .pairs
                .iter()
                .find(|(stored, _)| self.comparer.matches(key, stored));
        }
        self.position(key, key.fingerprint(&self.comparer))
            .map(|i| &self.pairs[i])
    }

    pub(super) fn hash_at(&self, index: usize) -> u64 {
        self.hashes
            .get(index)
            .copied()
            .unwrap_or_else(|| fingerprint(&self.pairs[index].0, &self.comparer))
    }

    // Small scalar maps keep only the dense vector. Promote before the
    // first object key, since its identity class requires session access.
    fn promote(&mut self) {
        self.hashes.extend(
            self.pairs
                .iter()
                .map(|(key, _)| fingerprint(key, &self.comparer)),
        );
        self.positions
            .reserve(self.len() + 1, |&pos| self.hashes[pos]);
        for i in 0..self.len() {
            self.link(i);
        }
    }

    fn link(&mut self, i: usize) {
        self.positions
            .insert_unique(self.hashes[i], i, |&pos| self.hashes[pos]);
    }

    fn unlink(&mut self, i: usize) {
        self.positions
            .find_entry(self.hashes[i], |&pos| pos == i)
            .expect("every pair has an index position")
            .remove();
    }

    pub(super) fn set_value(&mut self, i: usize, value: Value) {
        self.pairs[i].1 = value;
    }

    pub(super) fn replace(&mut self, i: usize, pair: Pair, hash: u64) {
        if self.positions.is_empty() {
            if !matches!(pair.0, Value::Object(_)) {
                self.pairs[i] = pair;
                return;
            }
            self.promote();
        }
        if self.hashes[i] != hash {
            self.unlink(i);
            self.hashes[i] = hash;
            self.link(i);
        }
        self.pairs[i] = pair;
    }

    pub(super) fn insert(&mut self, i: usize, pair: Pair, hash: u64) {
        if self.positions.is_empty() {
            if self.len() < LINEAR_LIMIT && !matches!(pair.0, Value::Object(_)) {
                self.pairs.insert(i, pair);
                return;
            }
            self.promote();
        }
        if i < self.len() {
            for pos in self.positions.iter_mut() {
                if *pos >= i {
                    *pos += 1;
                }
            }
        }
        self.pairs.insert(i, pair);
        self.hashes.insert(i, hash);
        self.link(i);
    }

    pub(super) fn remove(&mut self, i: usize, ordered: bool) {
        if self.positions.is_empty() {
            self.pairs.remove(i);
            return;
        }
        self.unlink(i);
        if ordered {
            self.pairs.remove(i);
            self.hashes.remove(i);
            if i < self.len() {
                for pos in self.positions.iter_mut() {
                    if *pos > i {
                        *pos -= 1;
                    }
                }
            }
        } else {
            self.pairs.swap_remove(i);
            self.hashes.swap_remove(i);
            if i < self.len() {
                let old = self.len();
                *self
                    .positions
                    .find_mut(self.hashes[i], |&pos| pos == old)
                    .expect("the last pair moved into the vacant slot") = i;
            }
        }
    }

    pub(super) fn splice(&mut self, range: Range<usize>, incoming: Vec<(Pair, u64)>) {
        if range.len() == incoming.len() {
            for (i, (pair, hash)) in range.zip(incoming) {
                self.replace(i, pair, hash);
            }
        } else if range.start == self.len() {
            for (pair, hash) in incoming {
                self.insert(self.len(), pair, hash);
            }
        } else {
            if self.positions.is_empty() {
                self.promote();
            }
            let (pairs, hashes): (Vec<_>, Vec<_>) = incoming.into_iter().unzip();
            self.pairs.splice(range.clone(), pairs);
            self.hashes.splice(range, hashes);
            self.positions.clear();
            for i in 0..self.len() {
                self.link(i);
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.pairs.clear();
        self.hashes.clear();
        self.positions.clear();
    }
}
