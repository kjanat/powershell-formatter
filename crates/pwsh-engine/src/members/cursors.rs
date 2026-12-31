//! Enumerators keep the source alive, observe array writes and check collection
//! versions on MoveNext and Reset. Current survives collection independently.
use super::*;
use crate::data::Argument as _;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::Enumerator;
use pwsh_runtime::Output;
type Exception<'a> = &'a dyn Fn(&'static str, String) -> Error;
use CursorKind::*;

const CURSOR_BYTES: usize = pwsh_runtime::Session::slot_bytes() + size_of::<Enumerator>();
const ENTRY_BYTES: usize = pwsh_runtime::Session::slot_bytes() + size_of::<(Value, Value)>();

pub(super) fn type_name(kind: CursorKind) -> String {
    match kind {
        Array => "System.ArrayEnumerator".into(),
        Chars => "System.CharEnumerator".into(),
        Runes => "System.Text.StringRuneEnumerator".into(),
        Hashtable => "System.Collections.Hashtable+HashtableEnumerator".into(),
        Ordered => {
            "System.Collections.Specialized.OrderedDictionary+OrderedDictionaryEnumerator".into()
        }
        List => "System.Collections.ArrayList+ArrayListEnumeratorSimple".into(),
        ListRange => "System.Collections.ArrayList+ArrayListEnumerator".into(),
        Strings => format!(
            "System.Collections.Generic.List`1+Enumerator[[System.String{}]]",
            catalog::CORE
        ),
    }
}

fn info(frame: &Frame<'_>, source: &Value) -> Option<(CursorKind, usize, u64)> {
    let Value::Object(h) = source else {
        return None;
    };
    let d = match frame.inspect(*h).ok()? {
        Object::Array(a) => return Some((Array, a.len(), 0)),
        Object::StringCollection(a) => {
            return Some((Strings, a.len(), frame.string_collection_version(*h).ok()?));
        }
        Object::List(_)
        | Object::View(DictionaryView {
            kind: ViewKind::Entries,
            ..
        }) => {
            return Some((
                if matches!(frame.inspect(*h),Ok(Object::List(l)) if l.is_range()) {
                    ListRange
                } else {
                    List
                },
                frame.list_count(*h).ok()?,
                frame.list_version(*h).ok()?,
            ));
        }
        Object::Dictionary(d) => d,
        Object::View(v) => {
            let Object::Dictionary(d) = frame.inspect(v.dictionary).ok()? else {
                return None;
            };
            d
        }
        _ => return None,
    };
    Some((
        if d.order() == Order::Ordered {
            Ordered
        } else {
            Hashtable
        },
        d.entries().len(),
        d.version(),
    ))
}

pub(super) fn create(
    frame: &mut Frame<'_>,
    source: &Value,
    method: Op,
    args: &[Value],
    span: Span,
    exception: Exception<'_>,
    bound: bool,
) -> Result<Output, Error> {
    let invalid = || Error::Invocation {
        span,
        id: "MethodCountCouldNotFindBest",
        message: invoke::count_error(method.name(), args.len()),
    };
    let mut list = None;
    let (mut kind, len, mut version) = match source {
        Value::Object(h) if matches!(frame.inspect(*h), Ok(Object::List(_))) => {
            list = Some(*h);
            let kind = if matches!(frame.inspect(*h),Ok(Object::List(l)) if l.is_range()) {
                ListRange
            } else {
                List
            };
            (kind, frame.list_window_count(*h).map_err(|_| invalid())?, 0)
        }
        Value::String(s) if method == Op::EnumerateRunes => (Runes, s.len(), 0),
        Value::String(s) => {
            // The cursor escapes the call. Keep one compact immutable slice
            // instead of an arena array of boxed character values.
            if frame.execution_limits().heap_bytes.is_some() {
                let bytes = crate::limits::text_bytes(s.encode_utf16().count());
                crate::limits::heap(frame, bytes.saturating_add(CURSOR_BYTES), span)?;
            }
            let units = crate::utf16::Utf16::encode(s);
            return cursor(
                frame,
                Value::Utf16(units[..].into()),
                Chars,
                0,
                units.len(),
                0,
            );
        }
        Value::Utf16(s) if method == Op::EnumerateRunes => (Runes, s.len(), 0),
        Value::Utf16(s) => (Chars, s.len(), 0),
        Value::Object(h) if let Ok(Object::Enumerator(e)) = frame.inspect(*h) => {
            crate::limits::heap(frame, CURSOR_BYTES, span)?;
            let state = *e.clone();
            return Ok(Some(Value::Object(
                frame.enumerator(state).map_err(|_| invalid())?,
            )));
        }
        _ => info(frame, source).ok_or_else(invalid)?,
    };
    let (start, end) = if let [first, count] = args {
        let n = |v: &Value, name: &str| {
            let v = v.integer_as::<i32>().ok_or_else(|| {
                let param = if !bound {
                    name
                } else if name == "index" {
                    "0"
                } else {
                    "1"
                };
                invoke::conversion_error(v, "Int32", method.name(), param, span)
            })?;
            usize::try_from(v).map_err(|_|exception("ArgumentOutOfRangeException",format!("{name} ('{v}') must be a non-negative value. (Parameter '{name}')\nActual value was {v}.")))
        };
        let start = n(first, "index")?;
        let end = start + n(count, "count")?;
        if end > len {
            return Err(exception("ArgumentException","Offset and length were out of bounds for the array or count is greater than the number of elements from index to the end of the source collection.".into()));
        }
        kind = ListRange;
        (start, end)
    } else {
        (0, len)
    };
    if let Some(h) = list {
        version=frame.list_version(h).map_err(|_|exception("InvalidOperationException","This range in the underlying list is invalid. A possible cause is that elements were removed.".into()))?;
    }
    crate::limits::heap(frame, CURSOR_BYTES, span)?;
    cursor(frame, source.clone(), kind, start, end, version)
}

fn cursor(
    frame: &mut Frame<'_>,
    source: Value,
    kind: CursorKind,
    start: usize,
    end: usize,
    version: u64,
) -> Result<Output, Error> {
    let state = Enumerator {
        source,
        kind,
        version,
        start,
        end,
        next: start,
        current: None,
        finished: false,
    };
    Ok(Some(Value::Object(
        frame
            .enumerator(state)
            .map_err(|_| Error::InvalidArgumentHandle)?,
    )))
}

pub(super) fn property(frame: &mut Frame<'_>, e: &Enumerator, key: Property) -> Option<Value> {
    if !matches!(
        key,
        Property::Current | Property::Key | Property::Value | Property::Entry
    ) {
        return None;
    }
    if e.kind == Runes && key == Property::Current {
        return Some(e.current.clone().unwrap_or(Value::Rune('\0')));
    }
    if e.kind == Array
        && key == Property::Current
        && e.current.is_some()
        && let Value::Object(h) = e.source
        && let Ok(Object::Array(a)) = frame.inspect(h)
    {
        return a.get(e.next.checked_sub(1)?).cloned();
    }
    let Some(value) = &e.current else {
        return Some(Value::Null);
    };
    if matches!(e.kind, Hashtable | Ordered)
        && let Value::Object(h) = value
        && let Ok(Object::Entry(pair)) = frame.inspect(*h)
    {
        let key = if key == Property::Current
            && let Value::Object(h) = e.source
            && let Ok(Object::View(view)) = frame.inspect(h)
        {
            match view.kind {
                ViewKind::Keys => Property::Key,
                ViewKind::Values => Property::Value,
                ViewKind::Entries => Property::Entry,
            }
        } else {
            key
        };
        return Some(match key {
            Property::Key => pair.0.clone(),
            Property::Value => pair.1.clone(),
            _ => Value::Object(frame.entry(pair.0.clone(), pair.1.clone()).ok()?),
        });
    }
    // PowerShell property syntax suppresses exceptions thrown by getters.
    if e.kind == Ordered {
        return Some(Value::Null);
    }
    (key == Property::Current).then(|| value.clone())
}

fn advance(frame: &mut Frame<'_>, e: &mut Enumerator, span: Span) -> Result<bool, Error> {
    if e.finished || e.next == e.end {
        e.current = None;
        e.finished = true;
        return Ok(false);
    }
    let i = e.next;
    let invalid = || Error::InvalidArgumentHandle;
    let list_item = |frame: &mut Frame<'_>, h| {
        if frame.execution_limits().heap_bytes.is_some() {
            let bytes = frame.list_item_growth_bytes(h, i).map_err(|_| invalid())?;
            crate::limits::heap(frame, bytes, span)?;
        }
        frame.list_item(h, i).map_err(|_| invalid())
    };
    let value = match &e.source {
        Value::String(s) => {
            let c = s
                .get(i..)
                .and_then(|s| s.chars().next())
                .ok_or_else(invalid)?;
            e.next += c.len_utf8() - 1;
            Value::Rune(c)
        }
        Value::Utf16(s) if e.kind == Runes => {
            let c = char::decode_utf16(s.get(i..).ok_or_else(invalid)?.iter().copied())
                .next()
                .ok_or_else(invalid)?
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            e.next += c.len_utf16() - 1;
            Value::Rune(c)
        }
        Value::Utf16(s) => Value::Char(*s.get(i).ok_or_else(invalid)?),
        Value::Object(h) => match frame.inspect(*h).map_err(|_| invalid())? {
            Object::Array(_) if e.kind == Array => Value::Null,
            Object::Array(a) => a.get(i).cloned().ok_or_else(invalid)?,
            Object::StringCollection(a) => a.get(i).cloned().ok_or_else(invalid)?.into(),
            Object::List(_)
            | Object::View(DictionaryView {
                kind: ViewKind::Entries,
                ..
            }) => list_item(frame, *h)?,
            Object::Dictionary(_) | Object::View(_) => {
                let map = match frame.inspect(*h).map_err(|_| invalid())? {
                    Object::View(v) => v.dictionary,
                    _ => *h,
                };
                // OrderedDictionaryEnumerator holds the underlying boxed
                // element. Mutating the box is observable, replacing the list
                // slot leaves an outstanding Current pointing at the old box.
                if e.kind == Ordered {
                    let entries = frame.view(map, ViewKind::Entries).map_err(|_| invalid())?;
                    list_item(frame, entries)?
                } else {
                    let Object::Dictionary(d) = frame.inspect(map).map_err(|_| invalid())? else {
                        return Err(invalid());
                    };
                    let (k, v) = d.entries().nth(i).ok_or_else(invalid)?;
                    crate::limits::heap(frame, ENTRY_BYTES, span)?;
                    Value::Object(frame.entry(k.clone(), v.clone()).map_err(|_| invalid())?)
                }
            }
            _ => return Err(invalid()),
        },
        _ => return Err(invalid()),
    };
    e.next += 1;
    e.current = Some(value);
    Ok(true)
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    h: Handle,
    name: Op,
    span: Span,
    exception: Exception<'_>,
) -> Result<Output, Error> {
    let runtime = |_| Error::InvalidArgumentHandle;
    let Object::Enumerator(state) = frame.inspect(h).map_err(runtime)? else {
        return Err(Error::InvalidArgumentHandle);
    };
    let mut e = *state.clone();
    if e.kind == Chars && e.source == Value::Null && matches!(name, Op::ReadCurrent | Op::MoveNext)
    {
        return Err(exception(
            "NullReferenceException",
            "Object reference not set to an instance of an object.".into(),
        ));
    }
    if let Some(key) = Property::getter(name) {
        if e.current.is_none() && !matches!(e.kind, Runes | Strings) {
            let reason = match e.kind {
                Hashtable if name == Op::ReadKey => "Enumeration has not started. Call MoveNext.",
                Hashtable => "Enumeration has either not started or has already finished.",
                _ if e.finished => "Enumeration already finished.",
                _ => "Enumeration has not started. Call MoveNext.",
            };
            return Err(exception("InvalidOperationException", reason.into()));
        }
        if e.kind == Ordered
            && let Some(v) = &e.current
            && !matches!(v,Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::Entry(_))))
        {
            if v == &Value::Null {
                return Err(exception(
                    "NullReferenceException",
                    "Object reference not set to an instance of an object.".into(),
                ));
            }
            let ty = super::type_name(frame, v, span)?;
            return Err(exception(
                "InvalidCastException",
                format!(
                    "Unable to cast object of type '{ty}' to type 'System.Collections.DictionaryEntry'."
                ),
            ));
        }
        return Ok(property(frame, &e, key));
    }
    if name == Op::Clone {
        crate::limits::heap(frame, CURSOR_BYTES, span)?;
        return Ok(Some(Value::Object(
            frame.clone_enumerator(h).map_err(runtime)?,
        )));
    }
    if name == Op::Dispose && e.kind != Chars {
        return Ok(None);
    }
    if name != Op::Dispose
        && !matches!(e.kind, Array | Chars | Runes)
        && info(frame, &e.source).is_none_or(|(_, _, version)| version != e.version)
    {
        return Err(exception(
            "InvalidOperationException",
            "Collection was modified; enumeration operation may not execute.".into(),
        ));
    }
    let result = match name {
        Op::Dispose => {
            if e.kind == Chars {
                e.source = Value::Null;
                e.current = None;
                e.finished = true;
                e.start = 0;
                e.end = 0;
                e.next = 0
            }
            None
        }
        Op::Reset => {
            e.next = e.start;
            e.finished = false;
            e.current = None;
            None
        }
        Op::MoveNext => Some(Value::Boolean(advance(frame, &mut e, span)?)),
        _ => {
            return Err(Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: invoke::count_error(name.name(), 0),
            });
        }
    };
    frame.update_enumerator(h, e).map_err(runtime)?;
    Ok(result)
}

// Implicit enumeration reports PowerShell's pipeline diagnostics, distinct
// from calling GetEnumerator or MoveNext as an explicit method.
pub(crate) fn start(frame: &mut Frame<'_>, source: &Value, span: Span) -> Result<Handle, Error> {
    let error = |_, detail: String| Error::Invocation {
        span,
        id: "ExceptionInGetEnumerator",
        message: format!(
            r#"The following exception occurred while trying to enumerate the collection: "{detail}"."#
        ),
    };
    match create(
        frame,
        source,
        crate::members::catalog::Operation::GetEnumerator,
        &[],
        span,
        &error,
        false,
    )? {
        Some(Value::Object(h)) => Ok(h),
        _ => Err(Error::InvalidArgumentHandle),
    }
}

pub(crate) fn next(frame: &mut Frame<'_>, h: Handle, span: Span) -> Result<Option<Value>, Error> {
    if let Ok(Object::FieldCursor(fields)) = frame.inspect(h) {
        if fields.has_next() {
            crate::limits::heap(
                frame,
                pwsh_runtime::Session::slot_bytes() + size_of::<pwsh_runtime::SerializationField>(),
                span,
            )?;
        }
        if !frame
            .advance_field(h, false)
            .map_err(|_| Error::InvalidArgumentHandle)?
        {
            return Ok(None);
        }
        return frame
            .current_field(h)
            .map(Value::Object)
            .map(Some)
            .map_err(|_| Error::InvalidArgumentHandle);
    }
    // A pipeline pulls MoveNext and Current together. Reserve both the
    // retained cursor box and the independent DictionaryEntry result before
    // consuming a record, so a failed allocation leaves the cursor in place.
    if frame.execution_limits().heap_bytes.is_some()
        && let Ok(Object::Enumerator(e)) = frame.inspect(h)
        && !e.finished
        && e.next < e.end
        && matches!(e.kind, Hashtable | Ordered)
        && let Value::Object(source) = e.source
        && matches!(frame.inspect(source), Ok(Object::Dictionary(_)))
    {
        let retained = if e.kind == Hashtable {
            ENTRY_BYTES
        } else {
            let i = e.next;
            let entries = frame
                .view(source, ViewKind::Entries)
                .map_err(|_| Error::InvalidArgumentHandle)?;
            frame
                .list_item_growth_bytes(entries, i)
                .map_err(|_| Error::InvalidArgumentHandle)?
        };
        crate::limits::heap(frame, retained.saturating_add(ENTRY_BYTES), span)?;
    }
    let error = |_, detail: String| Error::Invocation {
        span,
        id: "BadEnumeration",
        message: format!("An error occurred while enumerating through a collection: {detail}."),
    };
    if invoke(
        frame,
        h,
        crate::members::catalog::Operation::MoveNext,
        span,
        &error,
    )? != Some(Value::Boolean(true))
    {
        return Ok(None);
    }
    invoke(frame, h, Op::ReadCurrent, span, &error)
}
