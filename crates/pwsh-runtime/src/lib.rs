#![doc = include_str!("../README.md")]

mod accounting;
mod heap;
pub use heap::HeapUsage;
mod managed;
pub use managed::ManagedBindingLimits;
pub use managed::ManagedBindingResource;
pub use managed::ManagedError;
pub use managed::ManagedLimits;
pub use managed::ManagedObject;
mod calendar;
pub use calendar::CultureComponent;
pub use calendar::CultureInfo;
pub use calendar::TimeZone;
pub use calendar::ZoneOffset;
mod adapted;
mod array;
pub use adapted::CursorKind;
pub use adapted::Enumerator;
pub use adapted::FieldCursor;
pub use adapted::Reference;
pub use adapted::SerializationField;
pub use adapted::SerializationInfo;
pub use adapted::StreamingContext;
pub use adapted::VariableKind;
mod collections;
pub use collections::List;
pub mod conversion;
mod lowercase;
mod operation;
pub use operation::Operation;

/// Unicode simple invariant lowercasing from the same ICU release as identifier lookup.
pub fn invariant_lowercase(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    if c == 'İ' {
        return c;
    }
    if let Some(mapped) = pwsh_icu::lower(c) {
        return mapped;
    }
    let code = u32::from(c);
    let i = lowercase::LOWER.partition_point(|&(_, last, _, _)| last < code);
    if let Some(&(first, _, step, mapped)) = lowercase::LOWER.get(i)
        && code >= first
        && (code - first).is_multiple_of(step)
    {
        return char::from_u32(mapped + code - first).unwrap();
    }
    c
}

mod float;
pub use type_binding::static_types;
mod type_binding;
pub mod type_catalog;
mod type_modifiers;
mod type_signature;
// Share identifier semantics without linking the syntax tree into the runtime.
#[path = "../../pwsh-ast/src/ordinal.rs"]
mod ordinal;

pub use array::Array;
pub use array::MetadataSequence;
pub use array::NamedElement;
pub use array::SignatureElement;
pub use array::split_array_type;
pub use collections::DictionaryComparer;
pub use collections::Key;
pub use float::invariant_double;
pub use float::invariant_single;
pub use float::powershell_double;
pub use float::powershell_single;
pub use type_binding::CallingConvention;
pub use type_binding::GenericArgument;
pub use type_binding::GenericBinding;
pub use type_binding::ParameterType;
pub use type_binding::ReturnType;
pub use type_binding::SignatureError;
pub use type_catalog::AssemblyId;
pub use type_catalog::DefinitionId;
pub use type_catalog::ParameterInfo;
pub use type_catalog::TypeFlags;
pub use type_catalog::TypeId;
pub use type_modifiers::ArrayRank;
pub use type_modifiers::InvalidTypeModifiers;
pub use type_modifiers::ModifierBuilder;
pub use type_modifiers::TypeModifier;
pub use type_modifiers::TypeModifiers;
pub use type_signature::NamedType;
pub use type_signature::TypeRef;
pub use type_signature::TypeSignature;
mod collation;
pub use collation::Collator;
mod globalization;
pub use globalization::StringComparer;
pub use globalization::current_culture;
pub use globalization::current_culture_info;
pub use globalization::current_ui_culture_info;
pub use globalization::host_culture;
pub use globalization::host_ui_culture;
pub use globalization::icu_version;
pub use globalization::invariant_culture_info;
pub use globalization::ordinal_uppercase;
#[cfg(windows)]
pub use pwsh_icu::nls::change_case as nls_change_case;
#[cfg(windows)]
pub use pwsh_icu::nls::date_patterns as nls_date_patterns;
pub use pwsh_icu::short_dates as icu_short_dates;
use std::rc::Rc;
use std::rc::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

/// One record or no emission. An emitted null is `Some(Value::Null)`.
pub type Output = Option<Value>;

/// A timestamp with a validated count of 100 ns ticks since 0001-01-01.
/// Unix and Windows sessions inherit the host time zone. The kind matters
/// when formatting round-trip strings and reading the Kind property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DateTime {
    ticks: i64,
    kind: DateTimeKind,
    occurrence: Option<ZoneOffset>,
}

pub mod enums;
pub use enums::DateTimeKind;
pub use enums::EnumValue;

impl DateTime {
    pub const MAX_TICKS: i64 = 3_155_378_975_999_999_999;

    pub fn new(ticks: i64, kind: DateTimeKind) -> Option<Self> {
        (0..=Self::MAX_TICKS).contains(&ticks).then_some(Self {
            ticks,
            kind,
            occurrence: None,
        })
    }

    pub fn with_ticks(self, ticks: i64) -> Option<Self> {
        (0..=Self::MAX_TICKS)
            .contains(&ticks)
            .then_some(Self { ticks, ..self })
    }
    pub fn date_data(self) -> u64 {
        let kind = if self.occurrence.is_some_and(ZoneOffset::is_daylight) {
            3
        } else {
            self.kind as u64
        };
        (kind << 62) | self.ticks as u64
    }
    pub fn ticks(self) -> i64 {
        self.ticks
    }
    pub fn kind(self) -> DateTimeKind {
        self.kind
    }
}

/// A reflected CLR value. Its type names, signatures and metadata tokens
/// are independent of session handles. These values are leaves for collection.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Metadata {
    pub type_name: Rc<str>,
    pub text: Rc<str>,
    pub name: Option<Rc<str>>,
    pub owner: Option<Rc<str>>,
    /// Closed owner of a type handle, interface mapping or mapped method. The catalogue key in
    /// `owner` identifies the definition for looking up method tokens.
    pub closed_owner: Option<TypeSignature>,
    pub token: i32,
}

/// Storage equality compares tags and payloads, with identity for objects.
/// PowerShell operators will supply their own conversions and case semantics.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// An assignment whose pipeline emitted no success records.
    AutomationNull,
    StreamingContext(enums::StreamingContextStates),
    /// PowerShell's explicit CLR null string marker. Ordinary $null
    /// converts to an empty string when a string parameter is selected.
    NullString,
    Metadata(Rc<Metadata>),
    DateTime(DateTime),
    Rune(char),
    TimeSpan(i64),
    DateOnly(i32),
    TimeOnly(i64),
    Culture(CultureInfo),
    CultureComponent(Rc<CultureComponent>),
    Enum(EnumValue),
    Comparer(StringComparer),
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
    BigInteger(Rc<num_bigint::BigInt>),
    /// One UTF-16 code unit, including either half of a surrogate pair.
    Char(u16),
    /// CLR type name, including the namespace and array rank if applicable.
    Type(Rc<str>),
    TypeSignature(TypeSignature),
    String(Rc<str>),
    /// CLR strings that contain unpaired UTF-16 surrogates.
    Utf16(Rc<[u16]>),
    Object(Handle),
}

impl Value {
    /// Preserve any unpaired surrogates in the original CLR code units.
    pub fn from_utf16(units: &[u16]) -> Self {
        ClrString::from_utf16(units).into()
    }

    /// CLR object equality for collections. Strings compare ordinally,
    /// numeric types remain distinct and handles compare by identity. Use
    /// [`Session::equals`] to also compare boxed value types by their fields.
    pub fn clr_equals(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::String(s), Self::Utf16(units)) | (Self::Utf16(units), Self::String(s)) => {
                s.encode_utf16().eq(units.iter().copied())
            }
            (Self::DateTime(a), Self::DateTime(b)) => a.ticks == b.ticks,
            (Self::Single(x), Self::Single(y)) if x.is_nan() && y.is_nan() => true,
            (Self::Double(x), Self::Double(y)) if x.is_nan() && y.is_nan() => true,
            (Self::Decimal(x), Self::Decimal(y)) => x.normalized() == y.normalized(),
            _ => self == other,
        }
    }
}

/// A nullable CLR string, including UTF-16 that Rust's `str` cannot represent.
/// Restrict collection mutations to leaf values because the collector does
/// not traverse string collections for heap handles.
#[derive(Clone, Debug)]
pub enum ClrString {
    Null,
    Text(Rc<str>),
    Utf16(Rc<[u16]>),
}

impl PartialEq for ClrString {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Utf16(a), Self::Utf16(b)) => a == b,
            (Self::Text(s), Self::Utf16(units)) | (Self::Utf16(units), Self::Text(s)) => {
                s.encode_utf16().eq(units.iter().copied())
            }
            _ => false,
        }
    }
}

impl Eq for ClrString {}

// Hash the same UTF-16 sequence for either representation. Serialization
// field names compare case-sensitively and may contain unpaired surrogates.
impl std::hash::Hash for ClrString {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Self::Null => return state.write_u8(0),
            Self::Text(s) => s.encode_utf16().for_each(|u| state.write_u16(u)),
            Self::Utf16(s) => s.iter().for_each(|&u| state.write_u16(u)),
        }
        state.write_u8(1);
    }
}

impl ClrString {
    pub fn from_utf16(units: &[u16]) -> Self {
        String::from_utf16(units)
            .map(Self::from)
            .unwrap_or_else(|_| Self::Utf16(units.into()))
    }
}

impl From<&str> for ClrString {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

impl From<String> for ClrString {
    fn from(text: String) -> Self {
        Self::Text(text.into())
    }
}

impl From<ClrString> for Value {
    fn from(s: ClrString) -> Self {
        match s {
            ClrString::Null => Self::Null,
            ClrString::Text(text) => Self::String(text),
            ClrString::Utf16(units) => Self::Utf16(units),
        }
    }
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

    // Decimal.Equals ignores trailing zeros and the sign of zero.
    pub fn normalized(self) -> (bool, u128, u8) {
        let mut magnitude = self.magnitude();
        let mut scale = self.scale;
        while scale > 0 && magnitude.is_multiple_of(10) {
            magnitude /= 10;
            scale -= 1;
        }
        (self.negative && magnitude != 0, magnitude, scale)
    }

    pub fn magnitude(self) -> u128 {
        let [lo, mid, hi] = self.coefficient;
        u128::from(lo) | (u128::from(mid) << 32) | (u128::from(hi) << 64)
    }

    pub fn scale(self) -> u8 {
        self.scale
    }
}

impl std::fmt::Display for Decimal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.magnitude();
        if self.negative && n != 0 {
            f.write_str("-")?;
        }
        let scale = usize::from(self.scale);
        let unit = 10u128.pow(u32::from(self.scale));
        write!(f, "{}", n / unit)?;
        if scale != 0 {
            write!(f, ".{:0scale$}", n % unit)?;
        }
        Ok(())
    }
}

/// A non-owning identity. Copying it never pins a slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Handle {
    index: usize,
    generation: u64,
}

/// A host root. Clones independently keep the reachable graph alive in its session.
#[must_use = "dropping the last retained root permits collection"]
#[derive(Clone, Debug)]
pub struct Retained {
    value: RetainedValue,
    _root: Option<Rc<()>>,
}

// Inline scalars require no allocation. Host-held strings and other
// heap-backed scalars must remain visible to the session across runs,
// including when the host only enables accounting after retaining them.
#[derive(Clone, Debug)]
enum RetainedValue {
    Inline(Value),
    Shared(Rc<Value>),
}

impl Retained {
    pub fn value(&self) -> &Value {
        match &self.value {
            RetainedValue::Inline(v) => v,
            RetainedValue::Shared(v) => v,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    StaleHandle,
    ExpectedArray,
    InvalidArrayShape,
    InvalidElementType,
    ExpectedDictionary,
    NullKey,
    ReadOnly,
    InvalidRange,
    IndexOutOfBounds,
}

/// An immutable view. Only frame methods can install new object edges.
#[derive(Debug)]
pub enum Object {
    Managed(Box<ManagedObject>),
    FormatterConverter,
    Array(Array),
    Reference(Box<Reference>),
    Enumerator(Box<Enumerator>),
    SerializationInfo(Box<SerializationInfo>),
    FieldCursor(Box<FieldCursor>),
    Field(Box<SerializationField>),
    Context(Box<StreamingContext>),
    Dictionary(Dictionary),
    Member(Box<BoundMember>),
    View(DictionaryView),
    List(Box<List>),
    Entry(Box<(Value, Value)>),
    StringCollection(Vec<ClrString>),
}

impl std::fmt::Display for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// A member captures its receiver by value. For an object, this is a traced
/// edge to the original object, even after the source variable is reassigned.
#[derive(Clone, Debug)]
pub struct BoundMember {
    pub receiver: Value,
    pub operation: Operation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemberKind {
    Method,
    ParameterizedProperty,
}

/// A live dictionary collection. Consumers enumerate the current entries.
#[derive(Clone, Copy, Debug)]
pub struct DictionaryView {
    pub dictionary: Handle,
    pub kind: ViewKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ViewKind {
    Entries,
    Keys,
    Values,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    Ordered,
    Unordered,
}

/// Hashtable keeps the first key spelling. OrderedDictionary updates its
/// ordered entry in place, retaining the original key in the lookup table.
/// Both index key positions. Only ordered dictionaries guarantee insertion order.
#[derive(Debug)]
pub struct Dictionary {
    entries: Box<collections::Entries>,
    version: u32,
    hash_size: u32,
    ordered: Option<Box<collections::Ordered>>,
}

impl Dictionary {
    pub fn order(&self) -> Order {
        if self.ordered.is_some() {
            Order::Ordered
        } else {
            Order::Unordered
        }
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = (&Value, &Value)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.lookup().get_name(key)
    }

    pub fn get_key(&self, key: Key<'_>) -> Option<&Value> {
        self.lookup().get_pair(key).map(|(_, v)| v)
    }
}

struct Slot {
    generation: u64,
    version: u64,
    host: Weak<()>,
    object: Object,
}

/// Optional resource budgets for native PowerShell execution. Each field is
/// independent. `None` imposes no host policy, while `Some(0)` permits zero.
/// These do not change managed VM limits or restrict direct host heap operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLimits {
    /// Aggregate native heap bytes for this session, including retained
    /// roots, live execution values and container backing storage.
    pub heap_bytes: Option<usize>,
    /// Elements per materialization, including dictionary entries, pipeline
    /// captures and the total slots of a single jagged construction or cast.
    pub collection_items: Option<usize>,
    /// UTF-16 code units in a string value.
    pub string_units: Option<usize>,
    /// Magnitude bits in an integer of type BigInteger. Zero uses zero bits.
    pub big_integer_bits: Option<u64>,
    /// Simultaneously active function invocations, excluding pipeline stages.
    pub call_depth: Option<usize>,
    /// Interpreter dispatches per execution, measured at cancellation points.
    pub steps: Option<u64>,
}

/// One long-lived heap. Dropping the session invalidates all its handles,
/// including retained ones. Slots are reused with a fresh process-wide ID.
#[derive(Default)]
pub struct Session {
    parse_limits: pwsh_ast::ParseLimits,
    execution_limits: ExecutionLimits,
    retained_scalars: std::collections::HashMap<accounting::ScalarId, Weak<Value>>,
    culture: globalization::Culture,
    time_zone: Option<TimeZone>,
    clock: Option<std::time::SystemTime>,
    cached_cultures: std::collections::HashMap<String, CultureInfo>,
    slots: Vec<Option<Slot>>,
    free: Vec<usize>,
    work: Vec<usize>,
    marked: Vec<bool>,
    // Weak identities only. Sweep removes cached views before slot reuse.
    views: std::collections::HashMap<(Handle, ViewKind), Handle>,
    // A boxed DictionaryEntry does not keep its containing ArrayList alive.
    // The same box can appear in more than one ordered dictionary.
    entry_owners: std::collections::HashMap<Handle, Vec<Handle>>,
    managed: managed::Runtime,
}

impl Session {
    /// Configure source parsing for subsequent engine calls. Already compiled
    /// scripts have no parsing cost when executed.
    pub fn set_parse_limits(&mut self, limits: pwsh_ast::ParseLimits) {
        self.parse_limits = limits;
    }

    pub fn parse_limits(&self) -> pwsh_ast::ParseLimits {
        self.parse_limits
    }

    /// Configure subsequent native executions, including calls to retained methods.
    pub fn set_execution_limits(&mut self, limits: ExecutionLimits) {
        self.execution_limits = limits;
    }

    pub fn execution_limits(&self) -> ExecutionLimits {
        self.execution_limits
    }

    pub fn frame(&mut self) -> Frame<'_> {
        Frame {
            session: self,
            execution_heap: HeapUsage::default(),
            output_field_separator: None,
        }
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
        let object = &self.slot(handle)?.object;
        if let Object::Dictionary(d) = object
            && let Some(base) = d.backing()
        {
            return Ok(&self.slot(base)?.object);
        }
        Ok(object)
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
        self.retained_scalars.retain(|_, v| v.strong_count() != 0);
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
        let mut managed_seen = std::collections::HashSet::new();
        self.managed.trace(None, &mut managed_seen, |h| {
            visit(&mut self.work, &Value::Object(h))
        });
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
                Object::List(list) => list.trace(|v| visit(&mut self.work, v)),
                Object::Dictionary(map) => {
                    if let Some(base) = map.backing() {
                        visit(&mut self.work, &Value::Object(base));
                    }
                    for h in map.boxed_entries() {
                        visit(&mut self.work, &Value::Object(h));
                    }
                    for (key, value) in map.trace_pairs() {
                        visit(&mut self.work, key);
                        visit(&mut self.work, value);
                    }
                }
                Object::Reference(r) => match &r.target {
                    adapted::ReferenceTarget::Cell(value) => visit(&mut self.work, value),
                    adapted::ReferenceTarget::Alias { cell, .. } => {
                        visit(&mut self.work, &Value::Object(*cell))
                    }
                },
                Object::Enumerator(e) => {
                    visit(&mut self.work, &e.source);
                    if let Some(value) = &e.current {
                        visit(&mut self.work, value);
                    }
                }
                Object::SerializationInfo(info) => {
                    for field in info.fields.iter() {
                        visit(&mut self.work, &field.value);
                    }
                }
                Object::FieldCursor(c) => {
                    for v in c.values() {
                        visit(&mut self.work, v);
                    }
                }
                Object::Field(f) => visit(&mut self.work, &f.value),
                Object::Context(c) => visit(&mut self.work, &c.payload),
                Object::FormatterConverter | Object::StringCollection(_) => {} // no heap edges
                Object::Entry(entry) => {
                    visit(&mut self.work, &entry.0);
                    visit(&mut self.work, &entry.1);
                }
                Object::Managed(m) => {
                    self.managed.trace(Some(m), &mut managed_seen, |h| {
                        visit(&mut self.work, &Value::Object(h))
                    });
                    if let Some(receiver) = m.receiver() {
                        visit(&mut self.work, receiver);
                    }
                }
                Object::Member(member) => visit(&mut self.work, &member.receiver),
                Object::View(view) => visit(&mut self.work, &Value::Object(view.dictionary)),
            }
        }
        self.views.retain(|_, h| self.marked[h.index]);
        self.entry_owners.retain(|entry, owners| {
            owners.retain(|owner| self.marked[owner.index]);
            self.marked[entry.index] && !owners.is_empty()
        });
        for (index, entry) in self.slots.iter_mut().enumerate() {
            if !self.marked[index] && entry.take().is_some() {
                self.free.push(index);
            }
        }
        self.collect_managed();
    }
}

/// A run's allocation scope. No implicit collection during the run.
/// Drop sweeps everything except host roots and their descendants, including
/// on early error, cancellation or unwinding.
pub struct Frame<'a> {
    session: &'a mut Session,
    execution_heap: HeapUsage,
    /// Active caller's $OFS for conversions of collections to strings.
    /// None selects the default space. Resolved text holds no heap handles.
    pub output_field_separator: Option<ClrString>,
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        self.session.collect();
    }
}

impl Frame<'_> {
    pub fn execution_limits(&self) -> ExecutionLimits {
        self.session.execution_limits()
    }

    fn allocate(&mut self, object: Object) -> Handle {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let generation = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("object identities exhausted");
        let slot = Some(Slot {
            generation,
            version: 0,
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

    pub fn dictionary(&mut self, order: Order) -> Handle {
        self.dictionary_with_comparer(order, DictionaryComparer::OrdinalIgnoreCase)
    }

    pub fn string_collection(&mut self, values: Vec<String>) -> Handle {
        self.allocate(Object::StringCollection(
            values.into_iter().map(ClrString::from).collect(),
        ))
    }

    fn edit_strings(
        &mut self,
        h: Handle,
        edit: impl FnOnce(&mut Vec<ClrString>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let slot = self.slot_mut(h)?;
        let Object::StringCollection(items) = &mut slot.object else {
            return Err(Error::InvalidElementType);
        };
        edit(items)?;
        slot.version = slot.version.wrapping_add(1);
        Ok(())
    }

    pub fn replace_string(
        &mut self,
        h: Handle,
        index: usize,
        value: impl Into<ClrString>,
    ) -> Result<(), Error> {
        self.edit_strings(h, |items| {
            let item = items.get_mut(index).ok_or(Error::IndexOutOfBounds)?;
            *item = value.into();
            Ok(())
        })
    }

    pub fn insert_string(
        &mut self,
        h: Handle,
        index: usize,
        value: impl Into<ClrString>,
    ) -> Result<(), Error> {
        self.edit_strings(h, |items| {
            if index > items.len() {
                return Err(Error::IndexOutOfBounds);
            }
            items.insert(index, value.into());
            Ok(())
        })
    }

    pub fn remove_string(&mut self, h: Handle, index: usize) -> Result<(), Error> {
        self.edit_strings(h, |items| {
            if index >= items.len() {
                return Err(Error::IndexOutOfBounds);
            }
            items.remove(index);
            Ok(())
        })
    }

    pub fn clear_strings(&mut self, h: Handle) -> Result<(), Error> {
        self.edit_strings(h, |items| {
            items.clear();
            Ok(())
        })
    }

    pub fn bind(&mut self, member: BoundMember) -> Result<Handle, Error> {
        self.session.validate(&member.receiver)?;
        Ok(self.allocate(Object::Member(Box::new(member))))
    }

    pub fn view(&mut self, dictionary: Handle, kind: ViewKind) -> Result<Handle, Error> {
        let dictionary = self.map_owner(dictionary)?;
        let Object::Dictionary(d) = self.inspect(dictionary)? else {
            return Err(Error::ExpectedDictionary);
        };
        let cache = d.order() == Order::Unordered || kind == ViewKind::Entries;
        if cache && let Some(h) = self.session.views.get(&(dictionary, kind)) {
            return Ok(*h);
        }
        let h = self.allocate(Object::View(DictionaryView { dictionary, kind }));
        if cache {
            self.session.views.insert((dictionary, kind), h);
        }
        Ok(h)
    }

    pub fn formatter_converter(&mut self) -> Handle {
        self.allocate(Object::FormatterConverter)
    }

    pub fn entry(&mut self, key: Value, value: Value) -> Result<Handle, Error> {
        self.session.validate(&key)?;
        self.session.validate(&value)?;
        Ok(self.allocate(Object::Entry(Box::new((key, value)))))
    }

    pub fn inspect(&self, handle: Handle) -> Result<&Object, Error> {
        self.session.inspect(handle)
    }

    fn slot_mut(&mut self, handle: Handle) -> Result<&mut Slot, Error> {
        self.session.slot(handle)?;
        Ok(self.session.slots[handle.index].as_mut().unwrap())
    }

    pub fn replace(&mut self, array: Handle, index: usize, value: Value) -> Result<(), Error> {
        let Object::Array(items) = self.inspect(array)? else {
            return Err(Error::ExpectedArray);
        };
        if items.sequence().is_some() {
            return Err(Error::ReadOnly);
        }
        self.validate_array_item(items, &value)?;
        let Object::Array(items) = &mut self.slot_mut(array)?.object else {
            unreachable!()
        };
        *items.items.get_mut(index).ok_or(Error::IndexOutOfBounds)? = value;
        Ok(())
    }

    pub fn set(&mut self, map: Handle, key: &str, value: Value) -> Result<(), Error> {
        self.set_key(map, Value::String(key.into()), value)
    }

    pub fn set_key(&mut self, map: Handle, key: Value, value: Value) -> Result<(), Error> {
        if matches!(key, Value::Null | Value::AutomationNull) {
            return Err(Error::NullKey);
        }
        self.session.validate(&key)?;
        self.session.validate(&value)?;
        self.put(map, key, value)
    }

    pub fn remove(&mut self, map: Handle, key: &str) -> Result<(), Error> {
        self.remove_key(map, &Value::String(key.into()))
    }

    pub fn remove_key(&mut self, map: Handle, key: &Value) -> Result<(), Error> {
        self.session.validate(key)?;
        self.delete(map, key)
    }

    pub fn clear(&mut self, map: Handle) -> Result<(), Error> {
        self.mutable_map(map)?.clear();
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
        let value = self.session.retain_scalar(value);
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
