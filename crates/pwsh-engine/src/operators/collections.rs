//! Collection arithmetic enumerates a single level and preserves object identity.
use super::*;
use pwsh_runtime::Array;
use pwsh_runtime::DictionaryComparer;
use pwsh_runtime::Handle;
use pwsh_runtime::enums::StringComparison;

// A plain array stream yields existing values. A cursor can also allocate
// boxes as it advances. Refresh the snapshot only when new slots appeared.
pub(crate) struct ArrayBudget {
    base: Option<(usize, usize)>,
    overhead: usize,
    span: Span,
}

impl ArrayBudget {
    pub(crate) fn new(frame: &Frame<'_>, element: &str, span: Span) -> Result<Self, Error> {
        let base = frame
            .execution_limits()
            .heap_bytes
            .map(|_| (frame.live_objects(), frame.heap_bytes()));
        let mut result = Self {
            base,
            overhead: Array::allocation_bytes(element, 1, 0),
            span,
        };
        result.check(frame, 0)?;
        Ok(result)
    }

    pub(crate) fn check(&mut self, frame: &Frame<'_>, count: usize) -> Result<(), Error> {
        limits::collection(frame, count, self.span)?;
        if let Some((live, base)) = &mut self.base {
            if *live != frame.live_objects() {
                *live = frame.live_objects();
                *base = frame.heap_bytes();
            }
            limits::heap_total(
                frame,
                base.saturating_add(self.overhead)
                    .saturating_add(count.saturating_mul(size_of::<Value>())),
                self.span,
            )?;
        }
        Ok(())
    }
}

fn extend(
    frame: &mut Frame<'_>,
    items: &mut Vec<Value>,
    mut stream: Stream,
    span: Span,
) -> Result<(), Error> {
    let mut budget = ArrayBudget::new(frame, "Object", span)?;
    while let Some(item) = stream.next(frame)? {
        budget.check(frame, items.len() + 1)?;
        items.push(item);
    }
    Ok(())
}

pub(super) fn add(
    frame: &mut Frame<'_>,
    left: &Value,
    right: &Value,
    span: Span,
) -> Result<Value, Error> {
    if let Value::Object(h) = left
        && let Object::Dictionary(d) = frame
            .inspect(*h)
            .map_err(|_| Error::InvalidArgumentHandle)?
    {
        return merge(frame, *h, d.order(), right, span);
    }
    let Some(stream) = Stream::collection(frame, left, span)? else {
        return missing_operator(frame, Binary::Add, left, span);
    };
    let mut items = Vec::new();
    extend(frame, &mut items, stream, span)?;
    if let Some(stream) = Stream::collection(frame, right, span)? {
        extend(frame, &mut items, stream, span)?;
    } else if *right != Value::AutomationNull {
        limits::array::<Value>(frame, items.len() + 1, span)?;
        items.push(right.clone());
    }
    frame
        .array(items)
        .map(Value::Object)
        .map_err(|_| Error::InvalidArgumentHandle)
}

fn merge(
    frame: &mut Frame<'_>,
    left: Handle,
    order: Order,
    right: &Value,
    span: Span,
) -> Result<Value, Error> {
    let right = match right {
        Value::Object(h) if matches!(frame.inspect(*h), Ok(Object::Dictionary(_))) => *h,
        _ => {
            return Err(Error::Invocation {
                span,
                id: "AddHashTableToNonHashTable",
                message: "A hash table can only be added to another hash table.".into(),
            });
        }
    };
    // '+' uses the left order and a fresh current-culture comparer, even
    // when the original dictionaries used case-sensitive keys.
    let comparer = DictionaryComparer::new(StringComparison::CurrentCultureIgnoreCase.into())
        .ok_or(Error::Unsupported(span))?;
    limits::heap_slot(frame, span)?;
    let result = frame.dictionary_with_comparer(order, comparer);
    let mut bytes = frame
        .execution_limits()
        .heap_bytes
        .map(|_| frame.heap_usage().bytes());
    let mut count = 0;
    for h in [left, right] {
        let Object::Dictionary(d) = frame.inspect(h).map_err(|_| Error::InvalidArgumentHandle)?
        else {
            unreachable!()
        };
        if d.invalid_ordered_capacity().is_some() {
            return Err(Error::Invocation {
                span,
                id: "System.ArgumentOutOfRangeException",
                message: "'capacity' must be non-negative. (Parameter 'capacity')".into(),
            });
        }
        let length = d.entries().len();
        // PowerShell enumerates Keys, then reads each value through
        // the indexer. A modified SyncRoot may differ from that index.
        // A slice-backed nth is constant time. Borrow the source again
        // per entry so we can mutate the result without staging a copy.
        for i in 0..length {
            let Object::Dictionary(source) =
                frame.inspect(h).map_err(|_| Error::InvalidArgumentHandle)?
            else {
                unreachable!()
            };
            let pair = source.entries().nth(i).unwrap();
            members::validate_entry(frame, pair, span)?;
            let key = pair.0.clone();
            if key == Value::Null {
                return Err(Error::Invocation {
                    span,
                    id: "System.ArgumentNullException",
                    message: "Value cannot be null. (Parameter 'key')".into(),
                });
            }
            let value = source
                .get_key(frame.key(&key))
                .cloned()
                .unwrap_or(Value::Null);
            if let Ok(Object::Dictionary(dest)) = frame.inspect(result)
                && let Some(original) = dest.original_key(frame.key(&key))
            {
                return Err(Error::Invocation {
                    span,
                    id: "System.ArgumentException",
                    message: format!(
                        "Item has already been added. Key in dictionary: '{}'  Key being added: '{}'",
                        members::diagnostic_text(frame, original, span),
                        members::diagnostic_text(frame, &key, span)
                    ),
                });
            }
            limits::collection(frame, count + 1, span)?;
            if let Some(total) = &mut bytes
                && let Ok(Object::Dictionary(dest)) = frame.inspect(result)
            {
                *total = total.saturating_add(
                    dest.key_insertion_heap_growth(matches!(key, Value::Object(_))),
                );
                limits::heap_total(frame, *total, span)?;
            }
            frame
                .insert_key(result, count, key, value)
                .map_err(|_| Error::InvalidArgumentHandle)?;
            count += 1;
        }
    }
    Ok(Value::Object(result))
}

pub(super) fn repeat(
    frame: &mut Frame<'_>,
    left: &Value,
    right: &Value,
    span: Span,
) -> Result<Value, Error> {
    let Value::Object(h) = left else {
        unreachable!()
    };
    let element = match frame
        .inspect(*h)
        .map_err(|_| Error::InvalidArgumentHandle)?
    {
        Object::Array(array) if array.sequence().is_none() => {
            if array.dimensions().len() != 1 {
                let ty = members::type_name(frame, left, span)?;
                let vector = format!("System.{}[]", array.element_type());
                return Err(Error::Invocation {
                    span,
                    id: "System.InvalidCastException",
                    message: format!("Unable to cast object of type '{ty}' to type '{vector}'."),
                });
            }
            Some(array.element_type().to_owned())
        }
        Object::Array(_)
        | Object::List(_)
        | Object::StringCollection(_)
        | Object::Enumerator(_)
        | Object::View(_)
        | Object::FieldCursor(_) => None,
        _ => return missing_operator(frame, Binary::Multiply, left, span),
    };
    let count = repeat_count::<u32>(frame, right, span)? as usize;
    if count == 1 && element.is_some() {
        return Ok(left.clone());
    }
    let mut items = Vec::new();
    let mut signature = None;
    if let Some(name) = &element {
        let Object::Array(array) = frame
            .inspect(*h)
            .map_err(|_| Error::InvalidArgumentHandle)?
        else {
            unreachable!()
        };
        let len = array.len().saturating_mul(count);
        if let Some(ty) = array.element_signature() {
            members::check_signature_array(frame, ty.signature(), len, span)?;
            signature = Some(ty.clone());
        } else {
            limits::typed_array(frame, name, 1, len, span)?;
        }
        items
            .try_reserve_exact(len)
            .map_err(|_| Error::Unsupported(span))?;
        if len != 0 {
            items.extend_from_slice(array);
        }
    } else {
        let mut stream = Stream::collection(frame, left, span)?.ok_or(Error::Unsupported(span))?;
        let mut budget = ArrayBudget::new(frame, "Object", span)?;
        // A zero repeat consumes cursors but never buffers discarded items.
        while let Some(item) = stream.next(frame)? {
            if count != 0 {
                budget.check(frame, (items.len() + 1).saturating_mul(count))?;
                items.push(item);
            }
        }
        budget.check(frame, items.len().saturating_mul(count))?;
        let additional = items.len().saturating_mul(count.saturating_sub(1));
        items
            .try_reserve_exact(additional)
            .map_err(|_| Error::Unsupported(span))?;
    }
    let len = items.len() * count;
    while items.len() < len {
        items.extend_from_within(..items.len().min(len - items.len()));
    }
    match signature {
        Some(ty) => frame.signature_array(ty, items),
        None => frame.typed_array(element.as_deref().unwrap_or("Object"), vec![len], items),
    }
    .map(Value::Object)
    .map_err(|_| Error::InvalidArgumentHandle)
}
