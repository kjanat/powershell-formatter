//! Methods specific to CLR arrays, dictionary views and mutable collections.
use super::auxiliary::equal;
use super::*;
use crate::data;
use pwsh_runtime::Output;

mod copy;
mod list;

type Exception<'a> = &'a dyn Fn(&'static str, String) -> Error;
const INDEX: &str =
    "Index was out of range. Must be non-negative and less than the size of the collection.";
const INSERT: &str = "Index was out of range. Must be non-negative and less than or equal to the size of the collection.";
const OFFSET: &str = "Offset and length were out of bounds for the array or count is greater than the number of elements from index to the end of the source collection.";

struct Call<'a> {
    h: Handle,
    method: &'a str,
    args: &'a [Value],
    span: Span,
    exception: Exception<'a>,
}

impl Call<'_> {
    fn runtime(&self, e: pwsh_runtime::Error) -> Error {
        match e {
            pwsh_runtime::Error::InvalidRange => (self.exception)(
                "InvalidOperationException",
                "This range in the underlying list is invalid. A possible cause is that elements were removed.".into(),
            ),
            _ => Error::Unsupported(self.span),
        }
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
        data::integer(v)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| {
                super::invoke::conversion_error(v, "Int32", self.method, param, self.span)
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

    fn comparer(&self, frame: &Frame<'_>, arg: &Value) -> Result<Option<&'static str>, Error> {
        match arg {
            Value::Null => Ok(None),
            Value::Comparer(name) => Ok(Some(name)),
            _ => Err(self.invalid_interface(frame, arg, "comparer", "IComparer")),
        }
    }

    fn validate_entry(&self, frame: &Frame<'_>, pair: (&Value, &Value)) -> Result<(), Error> {
        if pair.0 == &Value::AutomationNull {
            if pair.1 == &Value::Null {
                return Err(self.fail(
                    "NullReferenceException",
                    "Object reference not set to an instance of an object.",
                ));
            }
            let ty = type_name(frame, pair.1, self.span)?;
            return Err((self.exception)(
                "InvalidCastException",
                format!(
                    "Unable to cast object of type '{ty}' to type 'System.Collections.DictionaryEntry'."
                ),
            ));
        }
        Ok(())
    }

    fn dictionary(&self, frame: &mut Frame<'_>) -> Result<Output, Error> {
        let h = self.h;
        if frame.is_read_only(h)
            && matches!(
                self.method,
                "Insert" | "RemoveAt" | "Clear" | "Add" | "set_Item" | "Remove"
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
            ("AsReadOnly", []) => {
                return frame
                    .read_only(h)
                    .map(|h| Some(Value::Object(h)))
                    .map_err(|e| self.runtime(e));
            }
            ("Insert", [index, key, value]) => {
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
                if let Some(actual) = map.original_key(key) {
                    let text = |v: &Value| {
                        data::scalar_string(v)
                            .or_else(|| type_name(frame, v, self.span).ok())
                            .unwrap_or_default()
                    };
                    return Err((self.exception)(
                        "ArgumentException",
                        format!(
                            "Item has already been added. Key in dictionary: '{}'  Key being added: '{}'",
                            text(actual),
                            text(key)
                        ),
                    ));
                }
                frame.insert_key(h, i, key.clone(), value.clone())
            }
            ("RemoveAt", [index]) => {
                let i = self.nonnegative(index, "index")?;
                if i >= len {
                    return Err(self.bad_value("index", i as i32, &format!("less than '{len}'")));
                }
                self.validate_entry(frame, map.entries().nth(i).unwrap())?;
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
        let text = |f: &mut Frame<'_>, v: &Value| {
            data::join_string(f, v, self.span, " ")
                .or_else(|| type_name(f, v, self.span).ok())
                .ok_or(Error::Unsupported(self.span))
        };
        match (self.method, self.args) {
            ("get_Item" | "Item", [i]) => {
                return Ok(Some(items[self.position(i, len, false)?].clone()));
            }
            ("Add", [v]) => {
                let s = text(frame, v)?;
                frame.insert_string(h, len, s)
            }
            ("Insert" | "set_Item", [i, v]) => {
                let insert = self.method == "Insert";
                let i = self.position(i, len, insert)?;
                let s = text(frame, v)?;
                if insert {
                    frame.insert_string(h, i, s)
                } else {
                    frame.replace_string(h, i, s)
                }
            }
            ("RemoveAt", [i]) => frame.remove_string(h, self.position(i, len, false)?),
            ("Clear", []) => frame.clear_strings(h),
            ("Contains" | "IndexOf" | "Remove", [v]) => {
                let query = string(text(frame, v)?);
                let Object::StringCollection(items) =
                    frame.inspect(h).map_err(|e| self.runtime(e))?
                else {
                    unreachable!()
                };
                let found = items.iter().position(|v| v == &query);
                if self.method == "Remove"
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
        if matches!(self.method, "Insert" | "RemoveAt" | "set_Item") {
            self.int(&self.args[0], "index")?;
        }
        let mut items = d.entries();
        let value = |(k, v): (&Value, &Value)| if keys { k.clone() } else { v.clone() };
        let result = match (self.method, self.args) {
            ("Item" | "get_Item", [i]) => {
                let i = self.position(i, items.len(), false)?;
                let pair = items.nth(i).unwrap();
                self.validate_entry(frame, pair)?;
                value(pair)
            }
            ("Contains" | "IndexOf", [v]) => found_value(
                self.method,
                items.position(|(k, x)| {
                    if keys {
                        key_eq(k, v)
                    } else {
                        equal(frame, x, v)
                    }
                }),
            ),
            ("Add" | "Insert" | "Clear" | "Remove" | "RemoveAt" | "set_Item", _) => {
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
            ("Add" | "Remove" | "RemoveAt" | "Insert", _) => {
                if matches!(self.method, "Insert" | "RemoveAt") {
                    self.int(&self.args[0], "index")?;
                }
                Err(self.fail("NotSupportedException", "Collection was of a fixed size."))
            }
            ("Initialize", []) => Ok(None), // CLR value types with user constructors are not representable here.
            ("Clear", []) => {
                let default =
                    Value::default_for(a.element_type()).ok_or(Error::Unsupported(self.span))?;
                for i in 0..a.len() {
                    frame
                        .replace(self.h, i, default.clone())
                        .map_err(|e| self.runtime(e))?;
                }
                Ok(None)
            }
            ("Equals" | "GetHashCode", _) => Err(Error::Invocation {
                span: self.span,
                id: "MethodCountCouldNotFindBest",
                message: format!(
                    r#"Cannot find an overload for "{}" and the argument count: "{}"."#,
                    self.method,
                    self.args.len()
                ),
            }),
            ("CompareTo", [other, comparer]) => {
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

fn key_eq(x: &Value, y: &Value) -> bool {
    match (x, y) {
        (Value::String(a), Value::String(b)) => identifier(a) == identifier(b),
        _ => x.clr_equals(y),
    }
}
fn found_value(method: &str, i: Option<usize>) -> Value {
    if method == "IndexOf" || method == "LastIndexOf" {
        Value::Int32(i.map_or(-1, |i| i as i32))
    } else {
        Value::Boolean(i.is_some())
    }
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    h: Handle,
    method: &str,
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
    if method == "CopyTo" {
        return call.copy(frame);
    }
    match frame.inspect(h).map_err(|e| call.runtime(e))? {
        Object::Dictionary(_) => call.dictionary(frame),
        Object::Array(_) => call.array(frame),
        Object::StringCollection(_) => call.strings(frame),
        Object::View(v) if v.kind != ViewKind::Entries => call.view(frame, *v),
        Object::View(_) | Object::List(_) => call.list(frame),
        Object::Entry(pair) => match (method, args) {
            ("set_Key" | "set_Value", [v]) => {
                frame
                    .set_entry(h, method == "set_Key", v.clone())
                    .map_err(|e| call.runtime(e))?;
                Ok(None)
            }
            ("ToString", []) => {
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
fn compare(x: &Value, y: &Value, comparer: Option<&str>) -> Option<i32> {
    if x.clr_equals(y) {
        return Some(0);
    }
    match (x, y) {
        (Value::Null, _) => Some(-1),
        (_, Value::Null) => Some(1),
        (Value::String(a), Value::String(b)) => {
            let mode = match comparer {
                Some("CurrentCultureIgnoreCase") => 1,
                Some("InvariantCulture") => 2,
                Some("InvariantCultureIgnoreCase") => 3,
                Some("Ordinal") => 4,
                Some("OrdinalIgnoreCase") => 5,
                _ => 0,
            };
            if mode >= 4 {
                let (x, y);
                let (a, b) = if mode == 5 {
                    x = identifier(a);
                    y = identifier(b);
                    (x.as_str(), y.as_str())
                } else {
                    (a.as_ref(), b.as_ref())
                };
                for (left, right) in a.encode_utf16().zip(b.encode_utf16()) {
                    if left != right {
                        return Some(i32::from(left) - i32::from(right));
                    }
                }
                return Some(a.encode_utf16().count() as i32 - b.encode_utf16().count() as i32);
            }
            Some(super::strings::compare_strings(a, b, mode) as i32)
        }
        _ => super::invoke::compare(x, y).map(|v| v as i32),
    }
}
