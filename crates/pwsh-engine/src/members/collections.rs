//! Methods specific to CLR arrays, dictionary views and mutable collections.
use super::auxiliary::equal;
use super::*;
use crate::data;
use crate::data::Argument as _;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::Output;
use pwsh_runtime::enums::StringComparison;

mod copy;
mod list;

type Exception<'a> = &'a dyn Fn(&'static str, String) -> Error;
const INDEX: &str =
    "Index was out of range. Must be non-negative and less than the size of the collection.";
const INSERT: &str = "Index was out of range. Must be non-negative and less than or equal to the size of the collection.";
const OFFSET: &str = "Offset and length were out of bounds for the array or count is greater than the number of elements from index to the end of the source collection.";

struct Call<'a> {
    h: Handle,
    method: Op,
    args: &'a [Value],
    span: Span,
    exception: Exception<'a>,
}

impl Call<'_> {
    fn runtime(&self, e: pwsh_runtime::Error) -> Error {
        super::invoke::runtime_error(e, self.exception)
    }

    fn fail(&self, id: &'static str, message: &str) -> Error {
        (self.exception)(id, message.into())
    }
    fn null(&self, name: &str) -> Error {
        (self.exception)(
            "ArgumentNullException",
            format!("Value cannot be null. (Parameter '{name}')"),
        )
    }
    fn bounds(&self, name: &str, detail: &str) -> Error {
        (self.exception)(
            "ArgumentOutOfRangeException",
            format!("{detail} (Parameter '{name}')"),
        )
    }
    fn bad_value(&self, name: &str, n: i32, detail: &str) -> Error {
        (self.exception)(
            "ArgumentOutOfRangeException",
            format!("{name} ('{n}') must be {detail}. (Parameter '{name}')\nActual value was {n}."),
        )
    }
    fn int(&self, v: &Value, param: &str) -> Result<i32, Error> {
        v.integer_as::<i32>().ok_or_else(|| {
            super::invoke::conversion_error(v, "Int32", self.method.name(), param, self.span)
        })
    }
    fn nonnegative(&self, v: &Value, param: &str) -> Result<usize, Error> {
        let n = self.int(v, param)?;
        usize::try_from(n).map_err(|_| self.bad_value(param, n, "a non-negative value"))
    }
    fn position(&self, v: &Value, len: usize, insert: bool) -> Result<usize, Error> {
        let i = self.int(v, "index")? as usize;
        if i < len || insert && i == len {
            Ok(i)
        } else {
            Err(self.bounds("index", if insert { INSERT } else { INDEX }))
        }
    }
    fn range(
        &self,
        start: &Value,
        count: &Value,
        len: usize,
    ) -> Result<std::ops::Range<usize>, Error> {
        let i = self.nonnegative(start, "index")?;
        let n = self.nonnegative(count, "count")?;
        if i + n > len {
            return Err(self.fail("ArgumentException", OFFSET));
        }
        Ok(i..i + n)
    }

    fn invalid_interface(
        &self,
        frame: &Frame<'_>,
        v: &Value,
        param: &str,
        interface: &str,
    ) -> Error {
        let text = data::scalar_string(v)
            .unwrap_or_else(|| type_name(frame, v, self.span).unwrap_or_default());
        let from = type_name(frame, v, self.span).unwrap_or_default();
        let method = self.method;
        Error::Invocation {
            span: self.span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{param}", with value: "{text}", for "{method}" to type "System.Collections.{interface}": "Cannot convert the "{text}" value of type "{from}" to type "System.Collections.{interface}".""#
            ),
        }
    }

    fn comparer<'b>(
        &self,
        frame: &Frame<'_>,
        arg: &'b Value,
    ) -> Result<Option<&'b pwsh_runtime::StringComparer>, Error> {
        match arg {
            Value::Null => Ok(None),
            Value::Comparer(name) => Ok(Some(name)),
            _ => Err(self.invalid_interface(frame, arg, "comparer", "IComparer")),
        }
    }

    fn validate_entry(&self, frame: &Frame<'_>, pair: (&Value, &Value)) -> Result<(), Error> {
        // CLR method invocation wraps the underlying exception.
        super::validate_entry(frame, pair, self.span).map_err(|error| match error {
            Error::Invocation { id, message, .. } => {
                (self.exception)(id.trim_start_matches("System."), message)
            }
            other => other,
        })
    }

    fn dictionary(&self, frame: &mut Frame<'_>) -> Result<Output, Error> {
        let h = self.h;
        if frame.is_read_only(h)
            && matches!(
                self.method,
                Op::Insert | Op::RemoveAt | Op::Clear | Op::Add | Op::WriteItem | Op::Remove
            )
        {
            return Err(self.fail(
                "NotSupportedException",
                "The OrderedDictionary is read-only and cannot be modified.",
            ));
        }
        let Object::Dictionary(map) = frame.inspect(h).map_err(|e| self.runtime(e))? else {
            unreachable!()
        };
        let len = map.entries().len();
        let result = match (self.method, self.args) {
            (Op::AsReadOnly, []) => {
                return frame
                    .read_only(h)
                    .map(|h| Some(Value::Object(h)))
                    .map_err(|e| self.runtime(e));
            }
            (Op::Insert, [index, key, value]) => {
                let i = self.nonnegative(index, "index")?;
                if i > len {
                    return Err(self.bad_value(
                        "index",
                        i as i32,
                        &format!("less than or equal to '{len}'"),
                    ));
                }
                if key == &Value::Null {
                    return Err(self.null("key"));
                }
                if let Some(actual) = map.original_key(frame.key(key)) {
                    return Err((self.exception)(
                        "ArgumentException",
                        format!(
                            "Item has already been added. Key in dictionary: '{}'  Key being added: '{}'",
                            diagnostic_text(frame, actual, self.span),
                            diagnostic_text(frame, key, self.span)
                        ),
                    ));
                }
                crate::limits::dictionary_key_insert(frame, map, key, self.span)?;
                frame.insert_key(h, i, key.clone(), value.clone())
            }
            (Op::RemoveAt, [index]) => {
                let i = self.nonnegative(index, "index")?;
                if i >= len {
                    return Err(self.bad_value("index", i as i32, &format!("less than '{len}'")));
                }
                self.validate_entry(frame, map.entries().nth(i).unwrap())?;
                if frame.execution_limits().heap_bytes.is_some() {
                    let bytes = frame
                        .dictionary_index_heap_growth(h, i, false)
                        .map_err(|e| self.runtime(e))?;
                    crate::limits::heap(frame, bytes, self.span)?;
                }
                frame.remove_key_at(h, i)
            }
            _ => return Err(Error::Unsupported(self.span)),
        };
        result.map_err(|e| self.runtime(e))?;
        Ok(None)
    }

    fn strings(&self, frame: &mut Frame<'_>) -> Result<Output, Error> {
        let h = self.h;
        let Object::StringCollection(items) = frame.inspect(h).map_err(|e| self.runtime(e))? else {
            unreachable!()
        };
        let len = items.len();
        let capacity = items.capacity();
        let grow = |frame: &Frame<'_>, s: &pwsh_runtime::ClrString| -> Result<(), Error> {
            crate::limits::collection(frame, len + 1, self.span)?;
            if frame.execution_limits().heap_bytes.is_some() {
                let mut usage = frame.heap_usage();
                usage.clr(s);
                usage.add_bytes(
                    pwsh_runtime::HeapUsage::vec_growth::<pwsh_runtime::ClrString>(
                        capacity,
                        len + 1,
                    ),
                );
                crate::limits::heap_total(frame, usage.bytes(), self.span)?;
            }
            Ok(())
        };
        let text = |f: &mut Frame<'_>, v: &Value| -> Result<_, Error> {
            let s = data::bind_string(f, v, self.span)?.ok_or(Error::Unsupported(self.span))?;
            crate::limits::value(f, &Value::from(s.clone()), self.span)?;
            Ok(s)
        };
        match (self.method, self.args) {
            (Op::ReadItem | Op::Item, [i]) => {
                return Ok(Some(items[self.position(i, len, false)?].clone().into()));
            }
            (Op::Add, [v]) => {
                let s = text(frame, v)?;
                grow(frame, &s)?;
                frame.insert_string(h, len, s)
            }
            (Op::Insert | Op::WriteItem, [i, v]) => {
                let insert = self.method == Op::Insert;
                let i = self.position(i, len, insert)?;
                let s = text(frame, v)?;
                if insert {
                    grow(frame, &s)?;
                    frame.insert_string(h, i, s)
                } else {
                    frame.replace_string(h, i, s)
                }
            }
            (Op::RemoveAt, [i]) => frame.remove_string(h, self.position(i, len, false)?),
            (Op::Clear, []) => frame.clear_strings(h),
            (Op::Contains | Op::IndexOf | Op::Remove, [v]) => {
                let query = text(frame, v)?;
                let Object::StringCollection(items) =
                    frame.inspect(h).map_err(|e| self.runtime(e))?
                else {
                    unreachable!()
                };
                let found = items.iter().position(|v| v == &query);
                if self.method == Op::Remove
                    && let Some(i) = found
                {
                    frame.remove_string(h, i).map_err(|e| self.runtime(e))?;
                }
                return Ok(Some(found_value(self.method, found)));
            }
            _ => return Err(Error::Unsupported(self.span)),
        }
        .map_err(|e| self.runtime(e))?;
        Ok(None)
    }

    fn view(&self, frame: &Frame<'_>, view: DictionaryView) -> Result<Output, Error> {
        let Object::Dictionary(d) = frame
            .inspect(view.dictionary)
            .map_err(|e| self.runtime(e))?
        else {
            unreachable!()
        };
        let keys = view.kind == ViewKind::Keys;
        if matches!(self.method, Op::Insert | Op::RemoveAt | Op::WriteItem) {
            self.int(&self.args[0], "index")?;
        }
        let mut items = d.entries();
        let value = |(k, v): (&Value, &Value)| if keys { k.clone() } else { v.clone() };
        let result = match (self.method, self.args) {
            (Op::Item | Op::ReadItem, [i]) => {
                let i = self.position(i, items.len(), false)?;
                let pair = items.nth(i).unwrap();
                self.validate_entry(frame, pair)?;
                value(pair)
            }
            (Op::Contains | Op::IndexOf, [v]) => found_value(
                self.method,
                items.position(|(k, x)| {
                    if keys {
                        d.matches_key(frame.key(v), k)
                    } else {
                        equal(frame, x, v)
                    }
                }),
            ),
            (Op::Add | Op::Insert | Op::Clear | Op::Remove | Op::RemoveAt | Op::WriteItem, _) => {
                let kind = if keys { "key" } else { "value" };
                return Err((self.exception)(
                    "NotSupportedException",
                    format!(
                        "Mutating a {kind} collection derived from a dictionary is not allowed."
                    ),
                ));
            }
            _ => return Err(Error::Unsupported(self.span)),
        };
        Ok(Some(result))
    }

    fn array(&self, frame: &mut Frame<'_>) -> Result<Output, Error> {
        let Object::Array(a) = frame.inspect(self.h).map_err(|e| self.runtime(e))? else {
            unreachable!()
        };
        match (self.method, self.args) {
            (Op::Add | Op::Remove | Op::RemoveAt | Op::Insert, _) => {
                if matches!(self.method, Op::Insert | Op::RemoveAt) {
                    self.int(&self.args[0], "index")?;
                }
                Err(self.fail("NotSupportedException", "Collection was of a fixed size."))
            }
            (Op::Initialize, []) => Ok(None), // CLR value types with user constructors are not representable here.
            (Op::Clear, []) if a.is_empty() => Ok(None),
            (Op::Clear, []) => {
                let default = if a.element_signature().is_some_and(|ty| ty.accepts_null()) {
                    Value::Null
                } else {
                    Value::default_for(a.element_type()).ok_or(Error::Unsupported(self.span))?
                };
                for i in 0..a.len() {
                    frame
                        .replace(self.h, i, default.clone())
                        .map_err(|e| self.runtime(e))?;
                }
                Ok(None)
            }
            (Op::Equals | Op::GetHashCode, _) => Err(Error::Invocation {
                span: self.span,
                id: "MethodCountCouldNotFindBest",
                message: format!(
                    r#"Cannot find an overload for "{}" and the argument count: "{}"."#,
                    self.method,
                    self.args.len()
                ),
            }),
            (Op::CompareTo, [other, comparer]) => {
                let cmp = self.comparer(frame, comparer)?;
                if other == &Value::Null {
                    return Ok(Some(Value::Int32(1)));
                }
                let Some(b) = (match other {
                    Value::Object(h) => match frame.inspect(*h) {
                        Ok(Object::Array(b)) if b.len() == a.len() => Some(b),
                        _ => None,
                    },
                    _ => None,
                }) else {
                    return Err(self.fail(
                        "ArgumentException",
                        "The object is not an array with the same number of elements as the array to compare it to. (Parameter 'other')",
                    ));
                };
                for (x, y) in a.iter().zip(b.iter()) {
                    if a.dimensions().len() != 1 || b.dimensions().len() != 1 {
                        return Err(self.fail(
                            "ArgumentException",
                            "Array was not a one-dimensional array.",
                        ));
                    }
                    let Some(cmp) = cmp else {
                        return Err(self.fail(
                            "NullReferenceException",
                            "Object reference not set to an instance of an object.",
                        ));
                    };
                    let comparison = compare(x, y, Some(cmp)).ok_or_else(|| {
                        let detail = x.scalar_type().map_or_else(
                            || "At least one object must implement IComparable.".to_owned(),
                            |ty| format!("Object must be of type {ty}."),
                        );
                        (self.exception)("ArgumentException", detail)
                    })?;
                    if comparison != 0 {
                        return Ok(Some(Value::Int32(comparison)));
                    }
                }
                Ok(Some(Value::Int32(0)))
            }
            _ => Err(Error::Unsupported(self.span)),
        }
    }
}

fn found_value(method: Op, i: Option<usize>) -> Value {
    if method == Op::IndexOf || method == Op::LastIndexOf {
        Value::Int32(i.map_or(-1, |i| i as i32))
    } else {
        Value::Boolean(i.is_some())
    }
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    h: Handle,
    method: Op,
    args: &[Value],
    span: Span,
    exception: Exception<'_>,
) -> Result<Output, Error> {
    let call = Call {
        h,
        method,
        args,
        span,
        exception,
    };
    if method == Op::CopyTo {
        return call.copy(frame);
    }
    match frame.inspect(h).map_err(|e| call.runtime(e))? {
        Object::Dictionary(_) => call.dictionary(frame),
        Object::Array(_) => call.array(frame),
        Object::StringCollection(_) => call.strings(frame),
        Object::View(v) if v.kind != ViewKind::Entries => call.view(frame, *v),
        Object::View(_) | Object::List(_) => call.list(frame),
        Object::Entry(pair) => match (method, args) {
            (Op::WriteKey | Op::WriteValue, [v]) => {
                if frame.execution_limits().heap_bytes.is_some() {
                    let bytes = frame
                        .entry_write_growth(h, method == Op::WriteKey, v)
                        .map_err(|e| call.runtime(e))?;
                    crate::limits::heap(frame, bytes, span)?;
                }
                frame
                    .set_entry(h, method == Op::WriteKey, v.clone())
                    .map_err(|e| call.runtime(e))?;
                Ok(None)
            }
            (Op::ToString, []) => {
                let text = |v: &Value| {
                    data::scalar_string(v)
                        .or_else(|| type_name(frame, v, span).ok())
                        .unwrap_or_default()
                };
                Ok(Some(string(format!(
                    "[{}, {}]",
                    text(&pair.0),
                    text(&pair.1)
                ))))
            }
            _ => Err(Error::Unsupported(span)),
        },
        _ => Err(Error::Unsupported(span)),
    }
}

// StringComparer also implements the non-generic IComparer. For non-string
// operands it falls back to the object's IComparable implementation.
pub(super) fn compare(
    x: &Value,
    y: &Value,
    comparer: Option<&pwsh_runtime::StringComparer>,
) -> Option<i32> {
    if x.clr_equals(y) {
        return Some(0);
    }
    match (x, y) {
        (Value::Null, _) => Some(-1),
        (_, Value::Null) => Some(1),
        (Value::String(_) | Value::Utf16(_), Value::String(_) | Value::Utf16(_)) => {
            match comparer {
                Some(cmp) => super::strings::Mode::from_comparer(cmp).compare_values(x, y),
                None => super::strings::compare_collection_strings(
                    x,
                    y,
                    StringComparison::CurrentCulture,
                ),
            }
        }
        (Value::Rune(a), Value::Rune(b)) => Some(*a as i32 - *b as i32),
        (Value::Char(a), Value::Char(b)) | (Value::UInt16(a), Value::UInt16(b)) => {
            Some(i32::from(*a) - i32::from(*b))
        }
        (Value::Int16(a), Value::Int16(b)) => Some(i32::from(*a) - i32::from(*b)),
        (Value::Byte(a), Value::Byte(b)) => Some(i32::from(*a) - i32::from(*b)),
        (Value::SByte(a), Value::SByte(b)) => Some(i32::from(*a) - i32::from(*b)),
        (Value::DateTime(a), Value::DateTime(b)) => Some(a.ticks().cmp(&b.ticks()) as i32),
        (Value::TimeSpan(a), Value::TimeSpan(b)) | (Value::TimeOnly(a), Value::TimeOnly(b)) => {
            Some(a.cmp(b) as i32)
        }
        (Value::DateOnly(a), Value::DateOnly(b)) => Some(a.cmp(b) as i32),
        (Value::Enum(a), Value::Enum(b)) if a.kind() == b.kind() => {
            Some(a.bits().cmp(&b.bits()) as i32)
        }
        _ => super::invoke::compare(x, y).map(|v| v as i32),
    }
}
