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

pub(crate) fn dictionary_insert(
    frame: &Frame<'_>,
    map: &pwsh_runtime::Dictionary,
    span: Span,
) -> Result<(), Error> {
    collection(
        frame,
        map.entries().len().max(map.lookup_entries().len()) + 1,
        span,
    )
}

// Validate the immediate value only. Containers retain shared handles and can
// be cyclic. Elements are checked at production, not by walking the graph.
pub(crate) fn value(frame: &Frame<'_>, v: &Value, span: Span) -> Result<(), Error> {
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
