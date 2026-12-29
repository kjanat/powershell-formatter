//! Ordered dictionary aliases and the ArrayList exposed by Keys.SyncRoot.
use super::Dictionary;
use super::Error;
use super::Frame;
use super::Handle;
use super::Object;
use super::Order;
use super::Value;
use super::ViewKind;
use super::ordinal_uppercase;

fn same_name(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.chars()
            .map(ordinal_uppercase)
            .eq(b.chars().map(ordinal_uppercase))
    }
}

// Ordinal casing operates on Unicode scalars, including supplementary
// letters. Preserve unpaired units verbatim instead of substituting U+FFFD.
fn folded_utf16(units: &[u16]) -> impl Iterator<Item = u32> + '_ {
    char::decode_utf16(units.iter().copied()).map(|unit| match unit {
        Ok(c) => ordinal_uppercase(c) as u32,
        Err(e) => u32::from(e.unpaired_surrogate()),
    })
}

pub(super) fn matches_name(value: &Value, name: &str) -> bool {
    match value {
        Value::String(s) => same_name(s, name),
        Value::Utf16(units) => {
            folded_utf16(units).eq(name.chars().map(|c| ordinal_uppercase(c) as u32))
        }
        _ => false,
    }
}

/// Compare PowerShell dictionary keys, including live key view lookups.
pub fn same_key(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(name), v) | (v, Value::String(name)) => matches_name(v, name),
        (Value::Utf16(a), Value::Utf16(b)) => folded_utf16(a).eq(folded_utf16(b)),
        _ => a.clr_equals(b),
    }
}

#[derive(Debug, Default)]
pub(super) struct Ordered {
    backing: Option<Handle>,
    initial_capacity: usize,
    capacity: usize,
    // CLR OrderedDictionary keeps a hashtable independent of its ArrayList.
    // A case-only key update replaces the visible DictionaryEntry but the
    // hashtable still knows the first spelling. Direct ArrayList mutations
    // also affect only the visible side.
    lookup: Option<Vec<(Value, Value)>>,
    // The exposed ArrayList contains boxed DictionaryEntry structs. Allocate
    // stable boxes lazily for direct Item access and enumerator cursors.
    boxes: Option<Vec<Option<Handle>>>,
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
    pub fn original_key(&self, key: &Value) -> Option<&Value> {
        self.lookup()
            .iter()
            .find(|(k, _)| same_key(k, key))
            .map(|(k, _)| k)
    }

    fn detached(&self) -> Option<&Vec<(Value, Value)>> {
        self.ordered.as_ref()?.lookup.as_ref()
    }
    fn detached_mut(&mut self) -> Option<&mut Vec<(Value, Value)>> {
        self.ordered.as_mut()?.lookup.as_mut()
    }

    pub(super) fn lookup(&self) -> &[(Value, Value)] {
        self.detached().unwrap_or(&self.entries)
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
            .chain(self.detached().into_iter().flatten())
    }

    fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
        if let Some(state) = self.ordered.as_mut() {
            grow(&mut state.capacity, self.entries.len());
        }
    }

    pub(super) fn put(&mut self, key: Value, value: Value) -> Result<(), Error> {
        self.prepare_insert();
        let Some(slot) = self.lookup().iter().position(|(k, _)| same_key(k, &key)) else {
            self.insert(self.entries.len(), key, value);
            return Ok(());
        };
        if let Some(state) = self.ordered.as_mut() {
            if state.lookup.is_none() && self.entries[slot].0 != key {
                state.lookup = Some(self.entries.clone());
            }
            // OrderedDictionary writes the hash table before searching the
            // list. A key removed through Keys.SyncRoot can still be found
            // by name, even when updating its list slot subsequently fails.
            let index = if let Some(lookup) = state.lookup.as_mut() {
                lookup[slot].1 = value.clone();
                self.entries
                    .iter()
                    .position(|(k, _)| same_key(k, &key))
                    .ok_or(Error::IndexOutOfBounds)?
            } else {
                slot
            };
            if let Some(boxes) = state.boxes.as_mut() {
                boxes[index] = None;
            }
            self.entries[index] = (key, value);
        } else {
            self.entries[slot].1 = value;
        }
        self.bump();
        Ok(())
    }

    fn insert(&mut self, index: usize, key: Value, value: Value) {
        if let Some(table) = self.detached_mut() {
            table.push((key.clone(), value.clone()));
        }
        if let Some(boxes) = self.boxes_mut() {
            boxes.insert(index, None);
        }
        self.entries.insert(index, (key, value));
        self.bump();
    }

    pub(super) fn delete(&mut self, key: &Value) {
        if let Some(i) = self.entries.iter().position(|(k, _)| same_key(k, key)) {
            self.remove_at(i);
        }
    }

    fn remove_at(&mut self, i: usize) {
        if let Some(boxes) = self.boxes_mut() {
            boxes.remove(i);
        }
        let (key, _) = self.entries.remove(i);
        if let Some(table) = self.detached_mut() {
            table.retain(|(k, _)| !same_key(k, &key));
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
    pub fn read_only(&mut self, h: Handle) -> Result<Handle, Error> {
        let Object::Dictionary(d) = self.inspect(h)? else {
            return Err(Error::ExpectedDictionary);
        };
        if d.order() != Order::Ordered {
            return Err(Error::ExpectedDictionary);
        }
        let backing = self.map_owner(h)?;
        let alias = self.dictionary(Order::Ordered);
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
        Ok(d.ordered.as_ref().map_or(0, |s| s.initial_capacity))
    }
    pub fn set_initial_capacity(&mut self, h: Handle, capacity: usize) -> Result<(), Error> {
        let d = self.mutable_map(h)?;
        if let Some(state) = d.ordered.as_mut() {
            state.initial_capacity = capacity;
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
        let (version, order, pairs) = (d.version, d.order(), d.entries.clone());
        let target = self.dictionary(order);
        self.set_initial_capacity(target, pairs.len())?;
        let copy = self.mutable_map(target)?;
        copy.version = version;
        for (k, v) in pairs {
            copy.prepare_insert();
            copy.insert(copy.entries.len(), k, v);
        }
        Ok(target)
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
        let map = self.mutable_map(h)?;
        if index > map.entries.len() {
            return Err(Error::IndexOutOfBounds);
        }
        map.prepare_insert();
        if map.get_key(&key).is_some() {
            return Err(Error::InvalidElementType);
        }
        map.insert(index, key, value);
        Ok(())
    }

    /// Update the exact list slot, retaining its spelling and position. A
    /// caller may have inserted a DictionaryEntry using the backing ArrayList,
    /// so the corresponding hash-table key may not yet exist.
    pub fn set_key_at(&mut self, h: Handle, index: usize, value: Value) -> Result<(), Error> {
        self.session.validate(&value)?;
        let d = self.mutable_map(h)?;
        if d.order() != Order::Ordered {
            return Err(Error::ExpectedDictionary);
        }
        let (key, current) = d.entries.get_mut(index).ok_or(Error::IndexOutOfBounds)?;
        if matches!(key, Value::AutomationNull) {
            return Err(Error::InvalidElementType);
        }
        if matches!(key, Value::Null) {
            return Err(Error::NullKey);
        }
        *current = value.clone();
        let key = key.clone();
        if let Some(boxes) = d.boxes_mut() {
            boxes[index] = None;
        }
        if let Some(table) = d.detached_mut() {
            if let Some((_, stored)) = table.iter_mut().find(|(k, _)| same_key(k, &key)) {
                *stored = value;
            } else {
                table.push((key, value));
            }
        }
        d.bump();
        Ok(())
    }

    pub fn remove_key_at(&mut self, h: Handle, index: usize) -> Result<(), Error> {
        let d = self.mutable_map(h)?;
        if index >= d.entries.len() {
            return Err(Error::IndexOutOfBounds);
        }
        if d.entries[index].0 == Value::AutomationNull {
            return Err(Error::InvalidElementType);
        }
        d.remove_at(index);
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
                d.entries[i] = pair.clone();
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
    fn list_info(&self, mut h: Handle) -> Result<(Handle, usize, usize, usize, u64), Error> {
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
            return Ok((h, start, extent.unwrap_or(len), cap, version));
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
        let (root, start, len, _, _) = self.list_info(h)?;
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
        Ok(self.list_info(h)?.2)
    }
    pub fn list_capacity(&self, h: Handle) -> Result<usize, Error> {
        Ok(self.list_info(self.list_root(h)?)?.3)
    }
    pub fn list_version(&self, h: Handle) -> Result<u64, Error> {
        Ok(self.list_info(h)?.4)
    }

    pub fn set_list_capacity(&mut self, h: Handle, capacity: usize) -> Result<(), Error> {
        let (root, _, len, _, _) = self.list_info(h)?;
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
        let (root, start, len, _, _) = self.list_info(h)?;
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
        let (root, start, len, _, _) = self.list_info(h)?;
        (start..start + len)
            .map(|i| self.list_item(root, i))
            .collect()
    }

    pub fn list_items(&mut self, h: Handle) -> Result<Vec<Value>, Error> {
        let (root, start, len, _, _) = self.list_info(h)?;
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
        let (root, start, len, _, _) = self.list_info(h)?;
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
            let mut incoming = Vec::with_capacity(new_len);
            let mut pairs = Vec::with_capacity(new_len);
            for item in items {
                if let Value::Object(h) = item
                    && let Ok(Object::Entry(pair)) = self.inspect(h)
                {
                    pairs.push(pair.as_ref().clone());
                    incoming.push(Some(h));
                    let owners = self.session.entry_owners.entry(h).or_default();
                    if !owners.contains(&owner) {
                        owners.push(owner);
                    }
                } else {
                    // An arbitrary object inserted into the exposed ArrayList
                    // is not a dictionary entry. Real keys cannot be AutomationNull.
                    pairs.push((Value::AutomationNull, item));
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
