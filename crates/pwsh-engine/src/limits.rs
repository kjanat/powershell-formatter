//! Native policy is separate from representability in the CLR value model.
use super::Error;
use super::Frame;
use super::Object;
use super::Span;
use super::Value;

const MAX_STRING_UNITS: usize = 0x3fff_ffdf;

/// Resource identified by [Error::ResourceLimit].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resource {
    Parse(pwsh_ast::ParseResource),
    ManagedBinding(pwsh_runtime::ManagedBindingResource),
    HeapBytes,
    CollectionItems,
    StringUnits,
    BigIntegerBits,
    CallDepth,
    Steps,
}

fn check(resource: Resource, limit: Option<u64>, size: u64, span: Span) -> Result<(), Error> {
    if let Some(limit) = limit
        && size > limit
    {
        return Err(Error::ResourceLimit {
            resource,
            limit,
            span,
        });
    }
    Ok(())
}

pub(crate) fn big_integer(frame: &Frame<'_>, bits: u64, span: Span) -> Result<(), Error> {
    check(
        Resource::BigIntegerBits,
        frame.execution_limits().big_integer_bits,
        bits,
        span,
    )
}

pub(crate) fn string(frame: &Frame<'_>, units: usize, span: Span) -> Result<(), Error> {
    check(
        Resource::StringUnits,
        frame.execution_limits().string_units.map(|n| n as u64),
        units as u64,
        span,
    )?;
    // CoreCLR String.MaxLength is measured in UTF-16 code units.
    if units > MAX_STRING_UNITS {
        return Err(Error::Unsupported(span));
    }
    Ok(())
}

pub(crate) fn text(frame: &Frame<'_>, text: &str, span: Span) -> Result<(), Error> {
    // UTF-8 byte length bounds UTF-16 length from above.
    if text.len()
        <= frame
            .execution_limits()
            .string_units
            .unwrap_or(usize::MAX)
            .min(MAX_STRING_UNITS)
    {
        return Ok(());
    }
    string(frame, text.encode_utf16().count(), span)
}

pub(crate) fn total(frame: &Frame<'_>, items: usize, span: Span) -> Result<(), Error> {
    check(
        Resource::CollectionItems,
        frame.execution_limits().collection_items.map(|n| n as u64),
        items as u64,
        span,
    )
}

pub(crate) fn collection(frame: &Frame<'_>, items: usize, span: Span) -> Result<(), Error> {
    total(frame, items, span)?;
    if items > pwsh_runtime::Array::MAX_LENGTH {
        return Err(Error::Unsupported(span));
    }
    Ok(())
}

pub(crate) fn remaining_heap(frame: &Frame<'_>) -> Option<usize> {
    frame
        .execution_limits()
        .heap_bytes
        .map(|n| n.saturating_sub(frame.heap_bytes()))
}

pub(crate) fn heap_total(frame: &Frame<'_>, bytes: usize, span: Span) -> Result<(), Error> {
    check(
        Resource::HeapBytes,
        frame.execution_limits().heap_bytes.map(|n| n as u64),
        bytes as u64,
        span,
    )
}

pub(crate) fn heap(frame: &Frame<'_>, additional_bytes: usize, span: Span) -> Result<(), Error> {
    if frame.execution_limits().heap_bytes.is_none() {
        return Ok(());
    }
    heap_total(
        frame,
        frame.heap_bytes().saturating_add(additional_bytes),
        span,
    )
}

pub(crate) fn items<T>(frame: &Frame<'_>, count: usize, span: Span) -> Result<(), Error> {
    heap(frame, count.saturating_mul(size_of::<T>()), span)
}

pub(crate) fn heap_slot(frame: &Frame<'_>, span: Span) -> Result<(), Error> {
    heap(frame, pwsh_runtime::Session::slot_bytes(), span)
}

pub(crate) fn text_bytes(units: usize) -> usize {
    units
        .saturating_mul(size_of::<u16>())
        .saturating_add(2 * size_of::<usize>())
}

pub(crate) fn heap_text(frame: &Frame<'_>, units: usize, span: Span) -> Result<(), Error> {
    heap(frame, text_bytes(units), span)
}

pub(crate) fn materialized_string(
    frame: &Frame<'_>,
    units: usize,
    span: Span,
) -> Result<(), Error> {
    string(frame, units, span)?;
    heap_text(frame, units, span)
}

pub(crate) fn materialized_items<T>(
    frame: &Frame<'_>,
    count: usize,
    span: Span,
) -> Result<(), Error> {
    collection(frame, count, span)?;
    items::<T>(frame, count, span)
}

pub(crate) fn array<T>(frame: &Frame<'_>, count: usize, span: Span) -> Result<(), Error> {
    collection(frame, count, span)?;
    heap(
        frame,
        pwsh_runtime::Session::slot_bytes().saturating_add(count.saturating_mul(size_of::<T>())),
        span,
    )
}

pub(crate) fn value(frame: &Frame<'_>, v: &Value, span: Span) -> Result<(), Error> {
    per_value(frame, v, span)?;
    if frame.execution_limits().heap_bytes.is_some() {
        let mut usage = frame.heap_usage();
        usage.value(v);
        heap_total(frame, usage.bytes(), span)?;
    }
    Ok(())
}

// Validate the immediate value only. Containers retain shared handles and can
// be cyclic. Elements are checked at production, not by walking the graph.
pub(crate) fn per_value(frame: &Frame<'_>, v: &Value, span: Span) -> Result<(), Error> {
    match v {
        Value::BigInteger(n) => big_integer(frame, n.bits(), span),
        Value::String(s) => text(frame, s, span),
        Value::Utf16(s) => string(frame, s.len(), span),
        Value::Object(h) if frame.execution_limits().collection_items.is_some() => {
            let count = match frame
                .inspect(*h)
                .map_err(|_| Error::InvalidArgumentHandle)?
            {
                Object::Array(a) => a.len(),
                Object::Dictionary(d) => d.entries().len().max(d.lookup_entries().len()),
                Object::StringCollection(items) => items.len(),
                Object::List(_) => frame
                    .list_window_count(*h)
                    .map_err(|_| Error::InvalidArgumentHandle)?,
                _ => return Ok(()),
            };
            collection(frame, count, span)
        }
        _ => Ok(()),
    }
}

pub(crate) fn typed_array(
    frame: &Frame<'_>,
    element: &str,
    rank: usize,
    len: usize,
    span: Span,
) -> Result<(), Error> {
    collection(frame, len, span)?;
    heap(
        frame,
        pwsh_runtime::Array::allocation_bytes(element, rank, len),
        span,
    )
}

pub(crate) fn dictionary_key_insert(
    frame: &Frame<'_>,
    map: &pwsh_runtime::Dictionary,
    key: &Value,
    span: Span,
) -> Result<(), Error> {
    collection(
        frame,
        map.entries().len().max(map.lookup_entries().len()) + 1,
        span,
    )?;
    if frame.execution_limits().heap_bytes.is_some() {
        heap(
            frame,
            map.key_insertion_heap_growth(matches!(key, Value::Object(_))),
            span,
        )?;
    }
    Ok(())
}

// The arena knows which objects are alive. The engine contributes storage
// that can grow outside the arena, including suspended callers and captures.
impl super::Scope<'_> {
    fn account(&self, usage: &mut pwsh_runtime::HeapUsage) {
        use super::Stream;
        use super::Target;
        let stages = |usage: &mut pwsh_runtime::HeapUsage, s: &super::Stages| {
            if !s.steps.is_empty() {
                usage.unique(&s.steps);
            }
        };
        stages(usage, &self.stages);
        usage.add_items::<(String, Value)>(self.variables.capacity());
        for (key, value) in &self.variables {
            usage.add_bytes(key.capacity());
            usage.value(value);
        }
        let refs = self.references.borrow();
        usage.add_items::<(String, pwsh_runtime::Handle)>(refs.capacity());
        for key in refs.keys() {
            usage.add_bytes(key.capacity());
        }
        usage.add_items::<(String, pwsh_ast::NodeId)>(self.functions.capacity());
        for key in self.functions.keys() {
            usage.add_bytes(key.capacity());
        }
        usage.add_items::<super::Resume<'_>>(self.branches.len());
        for branch in &self.branches {
            if let Some((s, _)) = &branch.capture {
                stages(usage, s);
            }
        }
        for assignment in self.assignment.iter().chain(
            self.branches
                .iter()
                .filter_map(|b| b.capture.as_ref().map(|(_, a)| a)),
        ) {
            usage.add_items::<Value>(assignment.outputs.capacity());
            usage.values(&assignment.outputs);
            usage.add_items::<Target<'_>>(assignment.targets().len());
            for target in assignment.targets() {
                match target {
                    Target::Member(v, ..) => usage.value(v),
                    Target::Index(v, i, ..) => {
                        usage.value(v);
                        usage.value(i);
                    }
                    Target::Variable(_) => {}
                }
            }
        }
        if let Some(pending) = &self.pending {
            stages(usage, &pending.stages);
            match &pending.stream {
                Stream::Batches(batches) => {
                    usage.add_items::<std::collections::VecDeque<Value>>(batches.capacity());
                    for batch in batches {
                        usage.add_items::<Value>(batch.capacity());
                        let (a, b) = batch.as_slices();
                        usage.values(a);
                        usage.values(b);
                    }
                }
                Stream::Scalar(values) => usage.values(values.as_slice()),
                Stream::Array(..) | Stream::Cursor(..) | Stream::Range(..) | Stream::Done => {}
            }
        }
    }
}

pub(super) fn scopes(
    frame: &mut Frame<'_>,
    scopes: &[super::Scope<'_>],
    span: Span,
) -> Result<(), Error> {
    let mut usage = pwsh_runtime::HeapUsage::default();
    // The top-level interpreter exists even for a single inline scalar.
    usage.add_items::<super::Scope<'_>>(scopes.len().saturating_sub(1));
    for scope in scopes {
        scope.account(&mut usage);
    }
    frame.replace_execution_heap(usage);
    heap(frame, 0, span)
}

pub(crate) fn reference_writes(
    frame: &Frame<'_>,
    writes: &[(pwsh_runtime::Handle, &Value)],
    span: Span,
) -> Result<(), Error> {
    if frame.execution_limits().heap_bytes.is_some() {
        let mut usage = frame.heap_usage();
        for &(h, value) in writes {
            usage.value(value);
            usage.add_bytes(frame.reference_write_growth(h, value));
        }
        heap_total(frame, usage.bytes(), span)?;
    }
    Ok(())
}

pub(crate) fn copy_entry(frame: &mut Frame<'_>, value: Value, span: Span) -> Result<Value, Error> {
    if frame.execution_limits().heap_bytes.is_some() {
        let bytes = frame.entry_copy_bytes(&value);
        if bytes != 0 {
            heap(frame, bytes, span)?;
        }
    }
    frame
        .copy_entry(value)
        .map_err(|_| Error::InvalidArgumentHandle)
}
