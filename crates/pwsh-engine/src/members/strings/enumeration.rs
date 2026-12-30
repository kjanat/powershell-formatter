//! A string argument can name several enum members. A collection converts
//! each element first, then combines their numeric values.
use super::*;
use crate::members::diagnostic_text;
use crate::members::type_name;
use pwsh_runtime::enums::NativeEnum;
use pwsh_runtime::enums::NormalizationForm;
use pwsh_runtime::enums::StringComparison;
use pwsh_runtime::enums::StringSplitOptions;
use std::collections::HashMap;
use std::collections::HashSet;

pub(in crate::members) trait StringEnum: NativeEnum {
    const PARAMETER: &'static str;
    const ERROR: &'static str;
}
impl StringEnum for StringComparison {
    const PARAMETER: &'static str = "comparisonType";
    const ERROR: &'static str = "The string comparison type passed in is currently not supported.";
}
impl StringEnum for StringSplitOptions {
    const PARAMETER: &'static str = "options";
    const ERROR: &'static str = "Value of flags is invalid.";
}
impl StringEnum for NormalizationForm {
    const PARAMETER: &'static str = "normalizationForm";
    const ERROR: &'static str = "Invalid or unsupported normalization form.";
}

// The array holds each allocation live for the duration of a call. Hash
// the allocation identity so that even a long aliased string is read once.
pub(super) fn string_id(arg: &Value) -> Option<*const u8> {
    match arg {
        Value::String(s) => Some(s.as_ptr()),
        Value::Utf16(u) => Some(u.as_ptr().cast()),
        _ => None,
    }
}

// Return the matching candidates on failure (empty for an unknown name).
fn named_bits<T: StringEnum>(text: &str) -> std::result::Result<i32, Vec<&'static str>> {
    let mut bits = 0;
    for token in text.split(',').map(str::trim) {
        if let Some(variant) = T::named(token) {
            bits |= variant.bits();
            continue;
        }
        let mut candidates = T::MEMBERS
            .iter()
            .copied()
            .filter(|(name, _)| {
                name.get(..token.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(token))
            })
            .peekable();
        let Some((name, value)) = candidates.next() else {
            return Err(Vec::new());
        };
        if candidates.peek().is_some() {
            return Err(std::iter::once(name)
                .chain(candidates.map(|(name, _)| name))
                .collect());
        }
        bits |= value;
    }
    Ok(bits)
}

// Only conversion failures need the comma-joined input. Account for all
// occurrences before allocating any of the expanded string.
fn joined_names(frame: &Frame<'_>, args: &[Value], span: Span) -> Result<String> {
    let mut units = args.len().saturating_sub(1);
    let mut lengths = HashMap::new();
    for arg in args {
        let len = lengths
            .entry(string_id(arg).unwrap())
            .or_insert_with(|| match arg {
                Value::String(s) => s.encode_utf16().count(),
                Value::Utf16(u) => u.len(),
                _ => unreachable!(),
            });
        units = units.saturating_add(*len);
    }
    crate::limits::string(frame, units, span)?;
    let mut text = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i != 0 {
            text.push(',');
        }
        match arg {
            Value::String(s) => text.push_str(s),
            Value::Utf16(u) => text.push_str(&String::from_utf16_lossy(u)),
            _ => unreachable!(),
        }
    }
    Ok(text)
}

impl Call<'_> {
    pub(super) fn enumeration<T: StringEnum>(&self, frame: &Frame<'_>, i: usize) -> Result<T> {
        enum_argument(
            frame,
            &self.args[i],
            self.span,
            self.method.name(),
            &self.parameter(i, T::PARAMETER),
            self.exception,
            || self.no_overload(),
        )
    }
}

pub(in crate::members) fn enum_argument<T: StringEnum>(
    frame: &Frame<'_>,
    v: &Value,
    span: Span,
    method: &str,
    parameter: &str,
    exception: &dyn Fn(&'static str, String) -> Error,
    no_overload: impl Fn() -> Error,
) -> Result<T> {
    let (param, full) = (T::PARAMETER, T::NAME);
    // A property bag or zero-initialized array bypasses normal conversion.
    let check_domain = |raw| {
        T::try_from(raw).map_err(|_| {
            exception(
                "ArgumentException",
                format!("{} (Parameter '{param}')", T::ERROR),
            )
        })
    };
    if let Value::Enum(n) = v
        && n.kind() == T::KIND
    {
        return check_domain(n.bits());
    }
    let fail = |detail: String| {
        let source = if *v == Value::NullString {
            String::new()
        } else {
            diagnostic_text(frame, v, span)
        };
        Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{parameter}", with value: "{source}", for "{method}" to type "{full}": "{detail}""#
            ),
        }
    };
    let validate = |n: i32, text: &str| {
        if let Ok(valid) = T::try_from(n) {
            Ok(valid)
        } else {
            Err(fail(format!(
                r#"Cannot convert value "{text}" to type "{full}" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{}"."#,
                T::NAMES.join(",")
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
        let bits = named_bits::<T>(text).map_err(|matches| {
            if matches.is_empty() {
                error(format!(
                    "Unable to match the identifier name {text} to a valid enumerator name. Specify one of the following enumerator names and try again:\n{}",
                    T::NAMES.join(", ")
                ))
            } else {
                let matches = matches.join(", ");
                error(format!(
                    "The identifier name {text} cannot be processed because it is either too similar or identical to the following enumerator names: {matches}. Use a more specific identifier name."
                ))
            }
        })?;
        validate(bits, text)
    };
    let convert = |arg: &Value| {
        if let Value::String(s) = arg {
            return parse(s);
        }
        let text = diagnostic_text(frame, arg, span);
        match arg {
            Value::Null | Value::AutomationNull => Err(no_overload()),
            Value::NullString => Err(fail(format!(
                r#"Cannot convert the "" value of type "System.Management.Automation.Language.NullString" to type "{full}"."#
            ))),
            Value::Char(_) | Value::Boolean(_) => {
                let source = type_name(frame, arg, span)?;
                Err(fail(format!(
                    r#"Cannot convert value "{text}" to type "{full}". Error: "Invalid cast from '{source}' to '{full}'.""#
                )))
            }
            Value::Enum(n) => validate(n.bits(), &text),
            _ => parse(&text),
        }
    };
    match v {
        Value::Object(h) if let Ok(Object::Array(array)) = frame.inspect(*h) => {
            // Only a single string can be a numeric literal. Multiple
            // strings act as comma-separated names, even for "1","1".
            if array.is_empty() {
                return parse("");
            }
            if let [arg] = &array[..] {
                return convert(arg);
            }
            let mut bits = 0;
            if array.iter().all(|arg| string_id(arg).is_some()) {
                // Repeated flags have no further effect. Keep the original
                // array for diagnostics, including every repeated name.
                let mut seen = HashSet::new();
                for arg in array.iter() {
                    if !seen.insert(string_id(arg).unwrap()) {
                        continue;
                    }
                    let text = match arg {
                        Value::String(s) => s.as_ref(),
                        Value::Utf16(u) => &String::from_utf16_lossy(u),
                        _ => unreachable!(),
                    };
                    let Ok(flags) = named_bits::<T>(text) else {
                        return parse(&joined_names(frame, array, span)?);
                    };
                    bits |= flags;
                }
                return match T::try_from(bits) {
                    Ok(valid) => Ok(valid),
                    Err(_) => validate(bits, &joined_names(frame, array, span)?),
                };
            }
            let mut aliases = HashMap::new();
            let mut converted = |arg: &Value| {
                let Some(id) = string_id(arg) else {
                    return convert(arg);
                };
                if let Some(&value) = aliases.get(&id) {
                    return Ok(value);
                }
                let value = convert(arg)?;
                aliases.insert(id, value);
                Ok(value)
            };
            for arg in array.iter() {
                bits |= converted(arg)?.bits();
            }
            if let Ok(valid) = T::try_from(bits) {
                return Ok(valid);
            }
            // Mixed arrays report the converted names, not the inputs.
            let mut text = String::new();
            for (i, arg) in array.iter().enumerate() {
                let name = converted(arg)?.into().to_string();
                crate::limits::string(
                    frame,
                    text.len().saturating_add(name.len() + usize::from(i != 0)),
                    span,
                )?;
                if i != 0 {
                    text.push(',');
                }
                text.push_str(&name);
            }
            validate(bits, &text)
        }
        Value::Object(h) if let Ok(Object::Dictionary(d)) = frame.inspect(*h) => {
            // A property bag initializes the enum's underlying field
            // directly. Its numeric domain is checked by the CLR method.
            let mut raw = 0;
            for (key, value) in d.entries() {
                let key = diagnostic_text(frame, key, span);
                if !key.eq_ignore_ascii_case("value__") {
                    return Err(fail(format!(
                        r#"Cannot create object of type "{full}". The property '{key}' was not found for the '{full}' object. The settable properties are: [value__ <System.Int32>]."#
                    )));
                }
                raw=value.integer_as::<i32>().ok_or_else(||{
                        let text=diagnostic_text(frame,value,span);
                        fail(format!(r#"Cannot create object of type "{full}". Cannot convert value "{text}" to type "System.Int32". Error: "The input string '{text}' was not in a correct format.""#))
                    })?;
            }
            check_domain(raw)
        }
        _ => convert(v),
    }
}
