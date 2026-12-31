//! String overloads use UTF-16 indices, including positions in surrogate pairs.
//! Delay conversion back to a Rust string until a method returns a string.
use crate::data::Argument as _;
use crate::members::catalog::Operation as Op;
mod comparison;
mod enumeration;
pub(super) use enumeration::enum_argument;
mod split;
pub(super) use comparison::Mode;
pub(super) use comparison::compare_collection_strings;
pub(crate) use comparison::compare_strings;

use super::binding::Param;
use super::binding::{self};
use super::invoke::conversion_error;
use super::invoke::count_error;
use super::invoke::property_error;
use super::string;
use crate::Error;
use crate::data;
use crate::utf16::Buffer;
use crate::utf16::Utf16;
use pwsh_ast::Span;
use pwsh_runtime::Frame;
use pwsh_runtime::Object;
use pwsh_runtime::Output;
use pwsh_runtime::Value;
use std::rc::Rc;
use unicode_normalization::UnicodeNormalization;

type Result<T> = std::result::Result<T, Error>;

// Text builders hold an immutable frame after argument binding. Take one
// heap snapshot, then compare projected lengths in constant time as we grow.
struct OutputBudget<'a, 's> {
    frame: &'a Frame<'s>,
    span: Span,
    remaining: Option<usize>,
}

impl<'a, 's> OutputBudget<'a, 's> {
    fn new(frame: &'a Frame<'s>, span: Span) -> Self {
        Self {
            frame,
            span,
            remaining: crate::limits::remaining_heap(frame),
        }
    }

    fn bytes(&self, additional: usize) -> Result<()> {
        if self
            .remaining
            .is_some_and(|remaining| additional > remaining)
        {
            crate::limits::heap(self.frame, additional, self.span)?;
        }
        Ok(())
    }

    fn string(&self, units: usize) -> Result<()> {
        crate::limits::string(self.frame, units, self.span)?;
        self.bytes(crate::limits::text_bytes(units))
    }
}

struct Call<'a> {
    text: &'a [u16],
    overload: &'a binding::Overload,
    method: Op,
    args: &'a [Value],
    span: Span,
    exception: &'a dyn Fn(&'static str, String) -> Error,
    bound: Option<usize>,
}

pub(super) fn invoke_utf16(
    frame: &mut Frame<'_>,
    text: &[u16],
    site: &binding::Call<'_>,
    bound: Option<usize>,
) -> Result<Output> {
    let (method, args, span, exception) =
        (site.method.operation, site.args, site.span, site.exception);
    let call = Call {
        text,
        overload: site.overload,
        method,
        args,
        span,
        exception,
        bound,
    };
    if method == Op::CopyTo {
        call.copy_to(frame)?;
        return Ok(None);
    }
    let value = match method {
        Op::Clone | Op::ToString => {
            if let [provider] = args
                && !super::buffers::format_provider(provider)
            {
                let text = super::diagnostic_text(frame, provider, span);
                let source = super::type_name(frame, provider, span)?;
                return Err(call.invalid_argument(
                    0,
                    "provider",
                    "System.IFormatProvider",
                    &text,
                    &format!(
                        r#". Error: "Invalid cast from '{source}' to 'System.IFormatProvider'.""#
                    ),
                ));
            }
            from_units(text, span)?
        }
        Op::CompareTo
        | Op::Equals
        | Op::GetHashCode
        | Op::StartsWith
        | Op::EndsWith
        | Op::Contains
        | Op::IndexOf
        | Op::LastIndexOf
        | Op::IndexOfAny
        | Op::LastIndexOfAny
        | Op::Replace => call.compare(frame)?,
        Op::ToUpper
        | Op::ToLower
        | Op::ToUpperInvariant
        | Op::ToLowerInvariant
        | Op::ToUpperOrdinal
        | Op::ToLowerOrdinal => call.case(frame)?,
        Op::Normalize | Op::IsNormalized => call.normalize(frame)?,
        Op::Trim | Op::TrimStart | Op::TrimEnd => call.trim(frame)?,
        Op::Split => call.split(frame)?,
        Op::ReplaceLineEndings => call.replace_lines(frame)?,
        Op::Chars | Op::ReadChars => {
            let i = call.int(0, "index")?;
            Value::Char(text.get(i as usize).copied().ok_or_else(|| {
                exception(
                    "IndexOutOfRangeException",
                    "Index was outside the bounds of the array.".into(),
                )
            })?)
        }
        Op::PadLeft | Op::PadRight | Op::Insert | Op::Remove | Op::Substring | Op::ToCharArray => {
            call.edit(frame)?
        }
        _ => return Err(call.no_overload()),
    };
    Ok(Some(value))
}

impl Call<'_> {
    fn no_overload(&self) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: count_error(self.method.name(), self.args.len()),
        }
    }

    fn parameter(&self, index: usize, name: &str) -> String {
        if self.bound.is_some() {
            index.to_string()
        } else {
            name.to_owned()
        }
    }

    fn int(&self, i: usize, parameter: &str) -> Result<i32> {
        let v = &self.args[i];
        if matches!(v, Value::Object(_)) {
            return Err(self.no_overload());
        }
        v.integer_as::<i32>().ok_or_else(|| {
            let target = if self.method == Op::Chars && self.bound.is_none() {
                Op::ReadChars
            } else {
                self.method
            };
            let err = conversion_error(
                v,
                "Int32",
                target.name(),
                &self.parameter(i, parameter),
                self.span,
            );
            if self.method == Op::Chars
                && let Error::Invocation { message, .. } = err
            {
                property_error(self.span, Op::Chars.name(), self.bound, false, message)
            } else {
                err
            }
        })
    }

    fn boolean(&self, frame: &mut Frame<'_>, index: usize) -> Result<bool> {
        self.args[index].boolean(frame, self.span)
    }

    fn null_argument(&self, parameter: &str) -> Error {
        (self.exception)(
            "ArgumentNullException",
            format!("Value cannot be null. (Parameter '{parameter}')"),
        )
    }

    fn string_arg(&self, frame: &mut Frame<'_>, index: usize) -> Result<Utf16<'_>> {
        data::bind_utf16(frame, &self.args[index], self.span)?.ok_or_else(|| self.no_overload())
    }

    fn unit(&self, v: &Value, index: usize, parameter: &str) -> Result<u16> {
        v.code_unit()
            .map_err(|detail| self.unit_error(v, index, parameter, "System.Char", &detail))
    }

    fn unit_error(
        &self,
        v: &Value,
        index: usize,
        parameter: &str,
        ty: &str,
        detail: &str,
    ) -> Error {
        if *v == Value::NullString {
            let param = self.parameter(index, parameter);
            let method = self.method;
            return Error::Invocation {
                span: self.span,
                id: "MethodArgumentConversionInvalidCastArgument",
                message: format!(
                    r#"Cannot convert argument "{param}", with value: "", for "{method}" to type "{ty}": "Cannot convert the "" value of type "System.Management.Automation.Language.NullString" to type "{ty}".""#
                ),
            };
        }
        let Some(text) = data::scalar_string(v) else {
            return self.no_overload();
        };
        self.invalid_argument(
            index,
            parameter,
            ty,
            &text,
            &format!(r#". Error: "{detail}""#),
        )
    }

    fn char_array(&self, frame: &Frame<'_>, index: usize, parameter: &str) -> Result<Utf16<'_>> {
        let v = &self.args[index];
        // A ReadOnlySpan can borrow the same units without binding a Char[].
        // Count UTF-16 elements before staging a converted array.
        let charge = |len| {
            if self.overload.params[index] == Param::CharArray {
                crate::limits::materialized_items::<u16>(frame, len, self.span)?;
            }
            Ok::<(), Error>(())
        };
        match v {
            Value::Null => Ok(Utf16::Borrowed(&[])),
            Value::String(s) => {
                if frame.execution_limits().collection_items.is_some()
                    || frame.execution_limits().heap_bytes.is_some()
                {
                    charge(s.encode_utf16().count())?;
                }
                Ok(Utf16::encode(s))
            }
            Value::Utf16(u) => {
                if self.overload.params[index] == Param::CharArray {
                    crate::limits::collection(frame, u.len(), self.span)?;
                }
                Ok(Utf16::Borrowed(u))
            }
            Value::Object(h) if let Ok(Object::Array(a)) = frame.inspect(*h) => {
                charge(a.len())?;
                a.iter().map(|item| {
                    item.code_unit().map_err(|reason| {
                        let param = self.parameter(index, parameter);
                        let source = data::scalar_string(item).unwrap_or_default();
                        let ty = super::type_name(frame, v, self.span).unwrap_or_default();
                        let method = self.method;
                        let message = format!(
                            r#"Cannot convert argument "{param}", with value: "{ty}", for "{method}" to type "System.Char[]": "Cannot convert value "{source}" to type "System.Char". Error: "{reason}"""#
                        );
                        Error::Invocation {
                            span: self.span,
                            id: "MethodArgumentConversionInvalidCastArgument",
                            message,
                        }
                    })
                }).collect()
            }
            Value::Boolean(_) => Err(self.unit_error(
                v,
                index,
                parameter,
                "System.Char[]",
                "Invalid cast from 'System.Boolean' to 'System.Char[]'.",
            )),
            _ => {
                let unit = v.code_unit().map_err(|reason| {
                    let text = data::scalar_string(v).unwrap_or_default();
                    let detail = format!(
                        r#"Cannot convert value "{text}" to type "System.Char". Error: "{reason}""#
                    );
                    self.unit_error(v, index, parameter, "System.Char[]", &detail)
                })?;
                charge(1)?;
                Ok(Utf16::unit(unit))
            }
        }
    }

    fn invalid_argument(
        &self,
        index: usize,
        name: &str,
        ty: &str,
        text: &str,
        detail: &str,
    ) -> Error {
        let parameter = self.parameter(index, name);
        let method = self.method;
        Error::Invocation {
            span: self.span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{parameter}", with value: "{text}", for "{method}" to type "{ty}": "Cannot convert value "{text}" to type "{ty}"{detail}""#
            ),
        }
    }

    fn rune(&self, frame: &Frame<'_>, i: usize, param: &str) -> Result<char> {
        let value = &self.args[i];
        let parameter = self.parameter(i, param);
        // PowerShell can construct a value type from a property bag. Rune's
        // fields are read-only, so only an empty dictionary can initialize it.
        if let Value::Object(h) = value
            && let Ok(Object::Dictionary(map)) = frame.inspect(*h)
        {
            let Some((key, _)) = map.entries().next() else {
                return Ok(char::default());
            };
            let key = super::diagnostic_text(frame, key, self.span);
            let name = super::type_name(frame, value, self.span)?;
            let method = self.method;
            let detail = if super::auxiliary::property(
                &Value::Rune(char::default()),
                super::Property::from_key(&super::identifier(&key)),
            )
            .is_some()
            {
                format!(r#""{key}" is a ReadOnly property."#)
            } else {
                format!(
                    "The property '{key}' was not found for the 'System.Text.Rune' object. There is no settable property available."
                )
            };
            return Err(Error::Invocation {
                span: self.span,
                id: "MethodArgumentConversionInvalidCastArgument",
                message: format!(
                    r#"Cannot convert argument "{parameter}", with value: "{name}", for "{method}" to type "System.Text.Rune": "Cannot create object of type "System.Text.Rune". {detail}""#
                ),
            });
        }
        super::auxiliary::rune_argument(value, self.method, self.span, &parameter, self.args.len())
    }

    fn culture(&self, i: usize) -> Result<Rc<str>> {
        let name = match self.args.get(i) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Culture(s)) => s.name(),
            None | Some(Value::Null) => pwsh_runtime::current_culture(),
            Some(v) => data::scalar_string(v)
                .ok_or_else(|| self.no_overload())?
                .into(),
        };
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(self.invalid_argument(
                i,
                "culture",
                "System.Globalization.CultureInfo",
                &name,
                &format!(
                    ". Error: \"Culture is not supported. (Parameter 'name')\n{name} is an invalid culture identifier.\""
                ),
            ));
        }
        Ok(name)
    }

    fn case(&self, frame: &Frame<'_>) -> Result<Value> {
        let name = if matches!(
            self.method,
            Op::ToUpperInvariant | Op::ToLowerInvariant | Op::ToUpperOrdinal | Op::ToLowerOrdinal
        ) {
            Rc::from("")
        } else {
            self.culture(0)?
        };
        let turkic = matches!(
            name.split(['-', '_'])
                .next()
                .unwrap()
                .to_ascii_lowercase()
                .as_str(),
            "tr" | "az"
        );
        let upper = matches!(
            self.method,
            Op::ToUpper | Op::ToUpperInvariant | Op::ToUpperOrdinal
        );
        let ordinal = matches!(self.method, Op::ToUpperOrdinal | Op::ToLowerOrdinal);
        crate::limits::materialized_string(frame, self.text.len(), self.span)?;
        #[cfg(windows)]
        if !ordinal
            && pwsh_runtime::icu_version().is_none()
            && let Some(mapped) = pwsh_runtime::nls_change_case(&name, self.text, upper)
        {
            return from_units(&mapped, self.span);
        }
        // CLR string casing uses simple, length-preserving mappings.
        let mut units = Buffer::with_capacity(self.text.len());
        for code in char::decode_utf16(self.text.iter().copied()) {
            match code {
                Err(e) => units.push(e.unpaired_surrogate()),
                Ok(c) => {
                    let mapped = match (upper, c) {
                        (true, 'i') if turkic => 'İ',
                        (false, 'I') if turkic => 'ı',
                        (true, 'ı') if !name.is_empty() => 'I',
                        (false, 'İ') if !name.is_empty() => 'i',
                        (true, 'ſ') if !ordinal => 'S',
                        (true, _) => pwsh_runtime::ordinal_uppercase(c),
                        _ => pwsh_runtime::invariant_lowercase(c),
                    };
                    units.extend_from_slice(mapped.encode_utf16(&mut [0; 2]));
                }
            }
        }
        from_units(&units, self.span)
    }

    fn normalize(&self, frame: &Frame<'_>) -> Result<Value> {
        use pwsh_runtime::enums::NormalizationForm;
        let form = if self.args.is_empty() {
            NormalizationForm::FormC
        } else {
            self.enumeration(frame, 0)?
        };
        let text = String::from_utf16(self.text).map_err(|_| {
            let param = if self.method == Op::Normalize {
                "strInput"
            } else {
                "source"
            };
            (self.exception)(
                "ArgumentException",
                format!("String contains invalid Unicode code points. (Parameter '{param}')"),
            )
        })?;
        let normalize = |chars: &mut dyn Iterator<Item = char>| {
            if self.method == Op::IsNormalized {
                return Ok(Value::Boolean(text.chars().eq(chars)));
            }
            let budget = OutputBudget::new(frame, self.span);
            let mut result = String::new();
            let mut units = 0;
            for c in chars {
                units += c.len_utf16();
                budget.string(units)?;
                result.push(c);
            }
            Ok(string(result))
        };
        match form {
            NormalizationForm::FormC => normalize(&mut text.nfc()),
            NormalizationForm::FormD => normalize(&mut text.nfd()),
            NormalizationForm::FormKC => normalize(&mut text.nfkc()),
            NormalizationForm::FormKD => normalize(&mut text.nfkd()),
        }
    }

    fn replace_lines(&self, frame: &mut Frame<'_>) -> Result<Value> {
        let replacement = if self.args.is_empty() {
            if cfg!(windows) {
                Utf16::Borrowed(&[13, 10])
            } else {
                Utf16::Borrowed(&[10])
            }
        } else {
            self.string_arg(frame, 0)?
        };
        let budget = OutputBudget::new(frame, self.span);
        let mut out = Buffer::default();
        let mut chars = self.text.iter().copied().peekable();
        while let Some(c) = chars.next() {
            if matches!(c, 13 | 10 | 12 | 0x85 | 0x2028 | 0x2029) {
                if c == 13 && chars.peek() == Some(&10) {
                    chars.next();
                }
                budget.string(out.len().saturating_add(replacement.len()))?;
                out.extend_from_slice(&replacement);
            } else {
                budget.string(out.len() + 1)?;
                out.push(c)
            }
        }
        from_units(&out, self.span)
    }

    fn range(&self, detail: impl Into<String>) -> Error {
        (self.exception)("ArgumentOutOfRangeException", detail.into())
    }

    fn nonnegative(&self, value: i32, param: &str) -> Result<usize> {
        usize::try_from(value).map_err(|_| {
            self.range(format!(
                "{param} ('{value}') must be a non-negative value. (Parameter '{param}')\nActual value was {value}."
            ))
        })
    }

    fn at_most(&self, value: i64, limit: i64, param: &str) -> Result<()> {
        if value > limit {
            return Err(self.range(format!(
                "{param} ('{value}') must be less than or equal to '{limit}'. (Parameter '{param}')\nActual value was {value}."
            )));
        }
        Ok(())
    }

    fn copy_to(&self, frame: &mut Frame<'_>) -> Result<()> {
        let [_, destination, _, _] = self.args else {
            return Err(self.no_overload());
        };
        let source = self.int(0, "sourceIndex")?;
        let dest = match data::convert(frame, "Char[]", destination.clone(), self.span) {
            Ok(value) => value,
            Err(error @ Error::ResourceLimit { .. }) => return Err(error),
            Err(error) => {
                // Bind the element errors to the method's array parameter.
                self.char_array(frame, 1, "destination")?;
                return Err(error);
            }
        };
        let offset = self.int(2, "destinationIndex")?;
        let count = self.int(3, "count")?;
        let Value::Object(h) = dest else {
            return Err((self.exception)(
                "ArgumentNullException",
                "Value cannot be null. (Parameter 'destination')".into(),
            ));
        };
        let Ok(Object::Array(array)) = frame.inspect(h) else {
            return Err(self.no_overload());
        };
        let n = self.nonnegative(count, "count")?;
        let start = self.nonnegative(source, "sourceIndex")?;
        self.at_most(
            i64::from(count),
            self.text.len() as i64 - i64::from(source),
            "sourceIndex",
        )?;
        let to = self.nonnegative(offset, "destinationIndex")?;
        self.at_most(
            i64::from(offset),
            array.len() as i64 - i64::from(count),
            "destinationIndex",
        )?;
        for (i, unit) in self.text.iter().copied().skip(start).take(n).enumerate() {
            frame
                .replace(h, to + i, Value::Char(unit))
                .map_err(|_| Error::Unsupported(self.span))?;
        }
        Ok(())
    }

    fn edit(&self, frame: &mut Frame<'_>) -> Result<Value> {
        let units = self.text;
        let mut result;
        let len = units.len() as i64;
        match self.method {
            Op::PadLeft | Op::PadRight => {
                let width = self.int(0, "totalWidth")?;
                let pad = if self.args.len() == 2 {
                    self.unit(&self.args[1], 1, "paddingChar")?
                } else {
                    32
                };
                let width = self.nonnegative(width, "totalWidth")?;
                if width <= units.len() {
                    return from_units(self.text, self.span);
                }
                crate::limits::materialized_string(frame, width, self.span)?;
                let extra = width - units.len();
                result = Buffer::with_capacity(width);
                result.extend_from_slice(units);
                result.resize(width, pad);
                if self.method == Op::PadLeft {
                    result.rotate_right(extra);
                }
            }
            Op::Insert => {
                let index = self.int(0, "startIndex")? as u32;
                if self.args[1] == Value::NullString {
                    return Err(self.null_argument("value"));
                }
                let addition = self.string_arg(frame, 1)?;
                self.at_most(index.into(), len, "startIndex")?;
                let pos = index as usize;
                let width = units.len().saturating_add(addition.len());
                crate::limits::materialized_string(frame, width, self.span)?;
                result = Buffer::with_capacity(width);
                result.extend_from_slice(&units[..pos]);
                result.extend_from_slice(&addition);
                result.extend_from_slice(&units[pos..]);
            }
            Op::ToCharArray => {
                let slice = if self.args.is_empty() {
                    units
                } else {
                    let start = self.int(0, "startIndex")? as u32;
                    let count = self.int(1, "length")?;
                    self.at_most(start.into(), len, "startIndex")?;
                    let n = self.nonnegative(count, "length")?;
                    self.at_most(start.into(), len - i64::from(count), "startIndex")?;
                    &units[start as usize..start as usize + n]
                };
                crate::limits::typed_array(frame, "Char", 1, slice.len(), self.span)?;
                let items = slice.iter().copied().map(Value::Char).collect();
                return Ok(Value::Object(
                    frame
                        .typed_array("Char", vec![slice.len()], items)
                        .map_err(|_| Error::Unsupported(self.span))?,
                ));
            }
            Op::Remove | Op::Substring => {
                let start = self.int(0, "startIndex")?;
                let remove = self.method == Op::Remove;
                let param = if remove { "count" } else { "length" };
                let count = if self.args.len() == 2 {
                    Some(self.int(1, param)?)
                } else {
                    None
                };
                if remove && count.is_none() && start < 0 {
                    return Err(
                        self.range("StartIndex cannot be less than zero. (Parameter 'startIndex')")
                    );
                }
                let from = self.nonnegative(start, "startIndex")?;
                if from > units.len() && !(remove && count.is_some()) {
                    return Err(self.range(
                        "startIndex cannot be larger than length of string. (Parameter 'startIndex')",
                    ));
                }
                let end = if let Some(n) = count {
                    let length = self.nonnegative(n, param)?;
                    if remove {
                        self.at_most(n.into(), len - i64::from(start), param)?;
                    }
                    if from + length > units.len() {
                        return Err(
                            self.range("Index and length must refer to a location within the string. (Parameter 'length')")
                        );
                    }
                    from + length
                } else {
                    units.len()
                };
                if remove {
                    crate::limits::materialized_string(
                        frame,
                        units.len() - (end - from),
                        self.span,
                    )?;
                    result = Buffer::with_capacity(units.len() - (end - from));
                    result.extend_from_slice(&units[..from]);
                    result.extend_from_slice(&units[end..]);
                } else {
                    crate::limits::materialized_string(frame, end - from, self.span)?;
                    return from_units(&units[from..end], self.span);
                }
            }
            _ => return Err(self.no_overload()),
        }
        from_units(&result, self.span)
    }
}

fn from_units(units: &[u16], span: Span) -> Result<Value> {
    if units.len() > i32::MAX as usize {
        return Err(Error::Unsupported(span));
    }
    Ok(Value::from_utf16(units))
}
