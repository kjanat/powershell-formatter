//! A string argument can name several enum members. A collection converts
//! each element first, then combines their numeric values.
use super::*;
use crate::members::diagnostic_text;
use crate::members::type_name;
use crate::members::types;

impl Call<'_> {
    pub(super) fn enumeration(&self, frame: &Frame<'_>, i: usize, ty: &str) -> Result<i32> {
        let (param, full) = match ty {
            "StringComparison" => ("comparisonType", "System.StringComparison"),
            "StringSplitOptions" => ("options", "System.StringSplitOptions"),
            "NormalizationForm" => ("normalizationForm", "System.Text.NormalizationForm"),
            _ => return Err(self.no_overload()),
        };
        // Already-typed arguments and property bags bypass PowerShell's
        // enum conversion. The CLR method still validates the underlying value.
        let check_domain = |raw| {
            if types::enum_name(ty, raw).is_some() {
                return Ok(raw);
            }
            let message = match ty {
                "StringComparison" => {
                    "The string comparison type passed in is currently not supported."
                }
                "StringSplitOptions" => "Value of flags is invalid.",
                _ => "Invalid or unsupported normalization form.",
            };
            Err((self.exception)(
                "ArgumentException",
                format!("{message} (Parameter '{param}')"),
            ))
        };
        let v = &self.args[i];
        if let Value::Enum(kind, n) = v
            && *kind == ty
        {
            return check_domain(*n);
        }
        let (_, names) = types::enumeration(ty).ok_or_else(|| self.no_overload())?;
        let labels = || {
            names
                .iter()
                .copied()
                .filter(|n| !n.is_empty())
                .collect::<Vec<_>>()
        };
        let fail = |detail: String| {
            let parameter = self.parameter(i, param);
            let method = self.method;
            let source = if *v == Value::NullString {
                String::new()
            } else {
                diagnostic_text(frame, v, self.span)
            };
            Error::Invocation {
                span: self.span,
                id: "MethodArgumentConversionInvalidCastArgument",
                message: format!(
                    r#"Cannot convert argument "{parameter}", with value: "{source}", for "{method}" to type "{full}": "{detail}""#
                ),
            }
        };
        let validate = |n: i32, text: &str| {
            if types::enum_name(ty, n).is_some() {
                Ok(n)
            } else {
                Err(fail(format!(
                    r#"Cannot convert value "{text}" to type "{full}" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{}"."#,
                    labels().join(",")
                )))
            }
        };
        let parse = |text: &str| {
            let error = |reason: String| {
                fail(format!(
                    r#"Cannot convert value "{text}" to type "{full}". Error: "{reason}""#
                ))
            };
            if let Ok(n) = text.trim().parse::<i32>() {
                return validate(n, text);
            }
            let mut bits = 0;
            for token in text.split(',').map(str::trim) {
                if let Some(index) = names
                    .iter()
                    .position(|name| !name.is_empty() && name.eq_ignore_ascii_case(token))
                {
                    bits |= index as i32;
                    continue;
                }
                let mut candidates = names
                    .iter()
                    .enumerate()
                    .filter(|(_, name)| {
                        !name.is_empty()
                            && name
                                .get(..token.len())
                                .is_some_and(|s| s.eq_ignore_ascii_case(token))
                    })
                    .peekable();
                let Some((index, _)) = candidates.next() else {
                    return Err(error(format!(
                        "Unable to match the identifier name {text} to a valid enumerator name. Specify one of the following enumerator names and try again:\n{}",
                        labels().join(", ")
                    )));
                };
                if candidates.peek().is_some() {
                    let matches = std::iter::once(names[index])
                        .chain(candidates.map(|(_, name)| *name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(error(format!(
                        "The identifier name {text} cannot be processed because it is either too similar or identical to the following enumerator names: {matches}. Use a more specific identifier name."
                    )));
                }
                bits |= index as i32;
            }
            validate(bits, text)
        };
        let convert = |arg: &Value| {
            let text = diagnostic_text(frame, arg, self.span);
            match arg {
                Value::Null | Value::AutomationNull => Err(self.no_overload()),
                Value::NullString => Err(fail(format!(
                    r#"Cannot convert the "" value of type "System.Management.Automation.Language.NullString" to type "{full}"."#
                ))),
                Value::Char(_) | Value::Boolean(_) => {
                    let source = type_name(frame, arg, self.span)?;
                    Err(fail(format!(
                        r#"Cannot convert value "{text}" to type "{full}". Error: "Invalid cast from '{source}' to '{full}'.""#
                    )))
                }
                Value::Enum(..) | Value::TypeCode(_) | Value::MemberType(_) => validate(
                    data::integer(arg).ok_or_else(|| self.no_overload())? as i32,
                    &text,
                ),
                _ => parse(&text),
            }
        };
        match v {
            Value::Object(h) if let Ok(Object::Array(array)) = frame.inspect(*h) => {
                if array
                    .iter()
                    .all(|arg| matches!(arg, Value::String(_) | Value::Utf16(_)))
                {
                    let text = array
                        .iter()
                        .map(|arg| diagnostic_text(frame, arg, self.span))
                        .collect::<Vec<_>>()
                        .join(",");
                    return parse(&text);
                }
                let mut bits = 0;
                for arg in array.iter() {
                    bits |= convert(arg)?;
                }
                if types::enum_name(ty, bits).is_some() {
                    return Ok(bits);
                }
                let text = array
                    .iter()
                    .map(|arg| {
                        convert(arg)
                            .ok()
                            .and_then(|n| types::enum_name(ty, n))
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                validate(bits, &text)
            }
            Value::Object(h) if let Ok(Object::Dictionary(d)) = frame.inspect(*h) => {
                // A property bag initializes the enum's underlying field
                // directly. Its numeric domain is checked by the CLR method.
                let mut raw = 0;
                for (key, value) in d.entries() {
                    let key = diagnostic_text(frame, key, self.span);
                    if !key.eq_ignore_ascii_case("value__") {
                        return Err(fail(format!(
                            r#"Cannot create object of type "{full}". The property '{key}' was not found for the '{full}' object. The settable properties are: [value__ <System.Int32>]."#
                        )));
                    }
                    raw=data::integer(value).and_then(|n|i32::try_from(n).ok()).ok_or_else(||{
                        let text=diagnostic_text(frame,value,self.span);
                        fail(format!(r#"Cannot create object of type "{full}". Cannot convert value "{text}" to type "System.Int32". Error: "The input string '{text}' was not in a correct format.""#))
                    })?;
                }
                check_domain(raw)
            }
            _ => convert(v),
        }
    }
}
