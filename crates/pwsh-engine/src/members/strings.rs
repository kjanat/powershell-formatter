//! String overloads use UTF-16 indices, including positions in surrogate pairs.
//! Delay conversion back to a Rust string until a method returns a string.
mod comparison;
mod split;
pub(super) use comparison::compare_collection_strings;
pub(crate) use comparison::compare_strings;

use super::invoke::conversion_error;
use super::invoke::count_error;
use super::invoke::property_error;
use super::string;
use crate::Error;
use crate::data;
use pwsh_ast::Span;
use pwsh_runtime::Frame;
use pwsh_runtime::Object;
use pwsh_runtime::Output;
use pwsh_runtime::Value;
use unicode_normalization::UnicodeNormalization;

type Result<T> = std::result::Result<T, Error>;

struct Call<'a> {
    text: &'a [u16],
    method: &'a str,
    args: &'a [Value],
    span: Span,
    exception: &'a dyn Fn(&'static str, String) -> Error,
    bound: Option<usize>,
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    text: &str,
    method: &str,
    args: &[Value],
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
    bound: Option<usize>,
) -> Result<Output> {
    invoke_utf16(
        frame,
        &text.encode_utf16().collect::<Vec<_>>(),
        method,
        args,
        span,
        exception,
        bound,
    )
}

pub(super) fn invoke_utf16(
    frame: &mut Frame<'_>,
    text: &[u16],
    method: &str,
    args: &[Value],
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
    bound: Option<usize>,
) -> Result<Output> {
    let call = Call {
        text,
        method,
        args,
        span,
        exception,
        bound,
    };
    if method == "CopyTo" {
        call.copy_to(frame)?;
        return Ok(None);
    }
    let value = match method {
        "Clone" | "ToString" if matches!(args, [] | [Value::Null] | [Value::Culture(_)]) => {
            from_units(text, span)?
        }
        "CompareTo" | "Equals" | "GetHashCode" | "StartsWith" | "EndsWith" | "Contains"
        | "IndexOf" | "LastIndexOf" | "IndexOfAny" | "LastIndexOfAny" | "Replace" => {
            call.compare(frame)?
        }
        "ToUpper" | "ToLower" | "ToUpperInvariant" | "ToLowerInvariant" | "ToUpperOrdinal"
        | "ToLowerOrdinal" => call.case()?,
        "Normalize" | "IsNormalized" => call.normalize()?,
        "Trim" | "TrimStart" | "TrimEnd" => call.trim(frame)?,
        "Split" => call.split(frame)?,
        "ReplaceLineEndings" => call.replace_lines(frame)?,
        "Chars" | "get_Chars" => {
            let i = call.int(0, "index")?;
            Value::Char(text.get(i as usize).copied().ok_or_else(|| {
                exception(
                    "IndexOutOfRangeException",
                    "Index was outside the bounds of the array.".into(),
                )
            })?)
        }
        "PadLeft" | "PadRight" | "Insert" | "Remove" | "Substring" | "ToCharArray" => {
            call.edit(frame)?
        }
        _ => return Err(call.no_overload()),
    };
    Ok(Some(value))
}

impl Call<'_> {
    fn ambiguous(&self) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: format!(
                r#"Multiple ambiguous overloads found for "{}" and the argument count: "{}"."#,
                self.method,
                self.args.len()
            ),
        }
    }

    fn no_overload(&self) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: count_error(self.method, self.args.len()),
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
        data::integer(v)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| {
                let target = if self.method == "Chars" && self.bound.is_none() {
                    "get_Chars"
                } else {
                    self.method
                };
                let err =
                    conversion_error(v, "Int32", target, &self.parameter(i, parameter), self.span);
                if self.method == "Chars"
                    && let Error::Invocation { message, .. } = err
                {
                    property_error(self.span, "Chars", self.bound, false, message)
                } else {
                    err
                }
            })
    }

    fn boolean(&self, frame: &mut Frame<'_>, index: usize) -> Result<bool> {
        match data::convert(frame, "Boolean", self.args[index].clone(), self.span)? {
            Value::Boolean(b) => Ok(b),
            _ => Err(self.no_overload()),
        }
    }

    fn null_argument(&self, parameter: &str) -> Error {
        (self.exception)(
            "ArgumentNullException",
            format!("Value cannot be null. (Parameter '{parameter}')"),
        )
    }

    fn string_arg(&self, frame: &mut Frame<'_>, index: usize) -> Result<Vec<u16>> {
        Ok(match &self.args[index] {
            Value::Rune(c) => c.encode_utf16(&mut [0; 2]).to_vec(),
            Value::Char(c) => vec![*c],
            Value::Utf16(v) => v.to_vec(),
            v => match data::bind_string(frame, v, self.span) {
                Some(pwsh_runtime::ClrString::Text(s)) => s.encode_utf16().collect(),
                Some(pwsh_runtime::ClrString::Utf16(units)) => units.to_vec(),
                _ => return Err(self.no_overload()),
            },
        })
    }

    fn unit(&self, v: &Value, index: usize, parameter: &str) -> Result<u16> {
        convert_unit(v)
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

    fn char_array(&self, frame: &Frame<'_>, index: usize, parameter: &str) -> Result<Vec<u16>> {
        let v = &self.args[index];
        match v {
            Value::Null => Ok(Vec::new()),
            Value::String(s) => Ok(s.encode_utf16().collect()),
            Value::Utf16(u) => Ok(u.to_vec()),
            Value::Object(h) if let Ok(Object::Array(a)) = frame.inspect(*h) => {
                a.iter().map(|item| {
                    convert_unit(item).map_err(|reason| {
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
                v, index, parameter, "System.Char[]",
                "Invalid cast from 'System.Boolean' to 'System.Char[]'.",
            )),
            _ => convert_unit(v).map(|c| vec![c]).map_err(|reason| {
                let text = data::scalar_string(v).unwrap_or_default();
                let detail = format!(
                    r#"Cannot convert value "{text}" to type "System.Char". Error: "{reason}""#
                );
                self.unit_error(v, index, parameter, "System.Char[]", &detail)
            }),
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

    // Overload selection distinguishes a strongly typed enum from a string
    // naming one of its values. Convert strings only after choosing the overload.
    fn enumeration(&self, i: usize, ty: &str) -> Result<i32> {
        let (param, full, names, values): (_, _, &[&str], &[i32]) = match ty {
            "StringComparison" => (
                "comparisonType",
                "System.StringComparison",
                &[
                    "CurrentCulture",
                    "CurrentCultureIgnoreCase",
                    "InvariantCulture",
                    "InvariantCultureIgnoreCase",
                    "Ordinal",
                    "OrdinalIgnoreCase",
                ],
                &[0, 1, 2, 3, 4, 5],
            ),
            "StringSplitOptions" => (
                "options",
                "System.StringSplitOptions",
                &["None", "RemoveEmptyEntries", "TrimEntries"],
                &[0, 1, 2],
            ),
            "NormalizationForm" => (
                "normalizationForm",
                "System.Text.NormalizationForm",
                &["FormC", "FormD", "FormKC", "FormKD"],
                &[1, 2, 5, 6],
            ),
            _ => return Err(self.no_overload()),
        };
        let v = &self.args[i];
        if let Value::Enum(kind, n) = v
            && *kind == ty
        {
            return Ok(*n);
        }
        let text = data::scalar_string(v).ok_or_else(|| self.no_overload())?;
        let err = |reason: &str| self.invalid_argument(i, param, full, &text, reason);
        if matches!(v, Value::Null) {
            return Err(self.no_overload());
        }
        if matches!(v, Value::Boolean(_)) {
            return Err(err(&format!(
                r#". Error: "Invalid cast from 'System.Boolean' to '{full}'.""#
            )));
        }
        let mut value = 0;
        for token in text.split(',').map(str::trim) {
            if let Some(pos) = names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(token))
            {
                value |= values[pos];
            } else if let Ok(n) = token.parse::<i32>() {
                value |= n;
            } else {
                return Err(err(&format!(
                    ". Error: \"Unable to match the identifier name {token} to a valid enumerator name. Specify one of the following enumerator names and try again:\n{}\"",
                    names.join(", ")
                )));
            }
        }
        if values.contains(&value) || (ty == "StringSplitOptions" && value == 3) {
            return Ok(value);
        }
        Err(err(&format!(
            r#" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{}"."#,
            names.join(",")
        )))
    }

    fn culture(&self, i: usize) -> Result<String> {
        let name = match self.args.get(i) {
            Some(Value::String(s) | Value::Culture(s)) => s.to_string(),
            None | Some(Value::Null) => "en-US".to_owned(),
            Some(v) => data::scalar_string(v).ok_or_else(|| self.no_overload())?,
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

    fn case(&self) -> Result<Value> {
        let name = if self.method.ends_with("Invariant") || self.method.ends_with("Ordinal") {
            String::new()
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
        let upper = self.method.starts_with("ToUpper");
        let ordinal = self.method.ends_with("Ordinal");
        // CLR string casing uses simple, length-preserving mappings.
        let mut units = Vec::with_capacity(self.text.len());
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

    fn normalize(&self) -> Result<Value> {
        let form = if self.args.is_empty() {
            1
        } else {
            self.enumeration(0, "NormalizationForm")?
        };
        let text = String::from_utf16(self.text).map_err(|_| {
            let param = if self.method == "Normalize" {
                "strInput"
            } else {
                "source"
            };
            (self.exception)(
                "ArgumentException",
                format!("String contains invalid Unicode code points. (Parameter '{param}')"),
            )
        })?;
        let s: String = match form {
            1 => text.nfc().collect(),
            2 => text.nfd().collect(),
            5 => text.nfkc().collect(),
            6 => text.nfkd().collect(),
            _ => return Err(self.no_overload()),
        };
        Ok(if self.method == "Normalize" {
            string(s)
        } else {
            Value::Boolean(text == s)
        })
    }

    fn replace_lines(&self, frame: &mut Frame<'_>) -> Result<Value> {
        let replacement = if self.args.is_empty() {
            if cfg!(windows) {
                vec![13, 10]
            } else {
                vec![10]
            }
        } else {
            self.string_arg(frame, 0)?
        };
        let mut out = Vec::new();
        let mut chars = self.text.iter().copied().peekable();
        while let Some(c) = chars.next() {
            if matches!(c, 13 | 10 | 12 | 0x85 | 0x2028 | 0x2029) {
                if c == 13 && chars.peek() == Some(&10) {
                    chars.next();
                }
                if out.len().saturating_add(replacement.len()) > data::MAX_ARRAY_ITEMS {
                    return Err(Error::Unsupported(self.span));
                }
                out.extend_from_slice(&replacement);
            } else {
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
        let mut units = self.text.to_vec();
        let len = units.len() as i64;
        match self.method {
            "PadLeft" | "PadRight" => {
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
                if width > data::MAX_ARRAY_ITEMS {
                    return Err(Error::Unsupported(self.span));
                }
                let extra = width - units.len();
                units.resize(width, pad);
                if self.method == "PadLeft" {
                    units.rotate_right(extra);
                }
            }
            "Insert" => {
                let index = self.int(0, "startIndex")? as u32;
                if self.args[1] == Value::NullString {
                    return Err(self.null_argument("value"));
                }
                let addition = self.string_arg(frame, 1)?;
                self.at_most(index.into(), len, "startIndex")?;
                let pos = index as usize;
                units.splice(pos..pos, addition);
            }
            "ToCharArray" => {
                let slice = if self.args.is_empty() {
                    &units[..]
                } else {
                    let start = self.int(0, "startIndex")? as u32;
                    let count = self.int(1, "length")?;
                    self.at_most(start.into(), len, "startIndex")?;
                    let n = self.nonnegative(count, "length")?;
                    self.at_most(start.into(), len - i64::from(count), "startIndex")?;
                    &units[start as usize..start as usize + n]
                };
                let items = slice.iter().copied().map(Value::Char).collect();
                return Ok(Value::Object(
                    frame
                        .typed_array("Char", vec![slice.len()], items)
                        .map_err(|_| Error::Unsupported(self.span))?,
                ));
            }
            "Remove" | "Substring" => {
                let start = self.int(0, "startIndex")?;
                let remove = self.method == "Remove";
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
                    units.drain(from..end);
                } else {
                    return from_units(&units[from..end], self.span);
                }
            }
            _ => return Err(self.no_overload()),
        }
        from_units(&units, self.span)
    }
}

fn convert_unit(value: &Value) -> std::result::Result<u16, String> {
    match value {
        Value::Boolean(_) | Value::Decimal(_) | Value::Double(_) | Value::Single(_) => {
            Err(format!(
                "Invalid cast from '{}' to 'Char'.",
                value.scalar_type().unwrap()
            ))
        }
        Value::String(s) => {
            let mut units = s.encode_utf16();
            units
                .next()
                .filter(|_| units.next().is_none())
                .ok_or_else(|| "String must be exactly one character long.".into())
        }
        Value::Utf16(u) => match u.as_ref() {
            [unit] => Ok(*unit),
            _ => Err("String must be exactly one character long.".into()),
        },
        _ => data::integer(value)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| "Value was either too large or too small for a character.".into()),
    }
}

fn from_units(units: &[u16], span: Span) -> Result<Value> {
    if units.len() > i32::MAX as usize {
        return Err(Error::Unsupported(span));
    }
    Ok(Value::from_utf16(units))
}
