//! Typed operands for overloaded methods. Only adapters owned by the native
//! engine are constructed here. No host type loading or execution is involved.
use super::*;
use crate::data;

const COMPARISON: &[&str] = &[
    "CurrentCulture",
    "CurrentCultureIgnoreCase",
    "InvariantCulture",
    "InvariantCultureIgnoreCase",
    "Ordinal",
    "OrdinalIgnoreCase",
];
const OPTIONS: &[&str] = &["None", "RemoveEmptyEntries", "TrimEntries"];
const FORMS: &[&str] = &["", "FormC", "FormD", "", "", "FormKC", "FormKD"];
pub(super) const CODES: &[&str] = &[
    "Empty", "Object", "DBNull", "Boolean", "Char", "SByte", "Byte", "Int16", "UInt16", "Int32",
    "UInt32", "Int64", "UInt64", "Single", "Double", "Decimal", "DateTime", "", "String",
];

fn short(name: &str) -> String {
    let key = name.to_ascii_lowercase();
    key.strip_prefix("system.").unwrap_or(&key).to_owned()
}

fn enumeration(name: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match short(name).as_str() {
        "stringcomparison" => ("StringComparison", COMPARISON),
        "stringsplitoptions" => ("StringSplitOptions", OPTIONS),
        "text.normalizationform" | "normalizationform" => ("NormalizationForm", FORMS),
        "typecode" => ("TypeCode", CODES),
        "management.automation.actionpreference" => {
            (crate::commands::ACTION_TYPE, crate::commands::ACTION_NAMES)
        }
        _ => return None,
    })
}

pub(crate) fn enum_name(ty: &str, n: i32) -> Option<&'static str> {
    if ty == "StringSplitOptions" && n == 3 {
        return Some("RemoveEmptyEntries, TrimEntries");
    }
    enumeration(ty)?
        .1
        .get(n as usize)
        .copied()
        .filter(|s| !s.is_empty())
}

fn enum_value(name: &str, key: &str) -> Option<Value> {
    let (ty, variants) = enumeration(name)?;
    let mut n = 0;
    for part in key.split(',') {
        let part = part.trim();
        let k = part.parse::<i32>().ok().or_else(|| {
            variants
                .iter()
                .position(|v| !v.is_empty() && v.eq_ignore_ascii_case(part))
                .map(|k| k as i32)
        })?;
        enum_name(ty, k)?;
        n |= k;
    }
    enum_name(ty, n)?;
    Some(if ty == "TypeCode" {
        Value::TypeCode(n as u8)
    } else {
        Value::Enum(ty, n)
    })
}

pub(crate) fn literal(name: &str, span: Span) -> Result<Value, Error> {
    let ty = match short(name).as_str() {
        "hashtable" | "collections.hashtable" => "Collections.Hashtable".into(),
        "management.automation.language.nullstring" => {
            "Management.Automation.Language.NullString".into()
        }
        "array" => "Array".into(),
        "datetime" => "DateTime".into(),
        "cultureinfo" | "globalization.cultureinfo" => "Globalization.CultureInfo".into(),
        "stringcomparison" => "StringComparison".into(),
        "management.automation.actionpreference" => "Management.Automation.ActionPreference".into(),
        "stringsplitoptions" => "StringSplitOptions".into(),
        "text.rune" => "Text.Rune".into(),
        _ => data::type_name(name).ok_or(Error::Unsupported(span))?,
    };
    Ok(Value::Type(format!("System.{ty}").into()))
}

pub(crate) fn static_value(name: &str, key: &str, span: Span) -> Result<Value, Error> {
    if key.eq_ignore_ascii_case("MaxValue") {
        return data::max_value(name, span);
    }
    if let Some(v) = enum_value(name, key) {
        return Ok(v);
    }
    let folded = key.to_ascii_lowercase();
    let value = match (short(name).as_str(), folded.as_str()) {
        ("management.automation.language.nullstring", "value") => Value::NullString,
        ("string", "empty") => string(""),
        ("double", "nan") => Value::Double(f64::NAN),
        ("double", "positiveinfinity") => Value::Double(f64::INFINITY),
        ("double", "negativeinfinity") => Value::Double(f64::NEG_INFINITY),
        ("single" | "float", "nan") => Value::Single(f32::NAN),
        ("single" | "float", "positiveinfinity") => Value::Single(f32::INFINITY),
        ("single" | "float", "negativeinfinity") => Value::Single(f32::NEG_INFINITY),
        ("management.automation.actionpreference" | "actionpreference", _) => {
            Value::Int32(match folded.as_str() {
                "silentlycontinue" => 0,
                "stop" => 1,
                "continue" => 2,
                "ignore" => 4,
                _ => return Err(Error::Unsupported(span)),
            })
        }
        ("cultureinfo" | "globalization.cultureinfo", "invariantculture") => {
            Value::Culture("".into())
        }
        ("cultureinfo" | "globalization.cultureinfo", "currentculture") => {
            Value::Culture("en-US".into())
        }
        ("stringcomparer", _) => Value::Comparer(
            COMPARISON
                .iter()
                .copied()
                .find(|s| s.eq_ignore_ascii_case(key))
                .ok_or(Error::Unsupported(span))?,
        ),
        ("management.automation.psmembertypes" | "psmembertypes", _) => match folded.as_str() {
            "method" => Value::MemberType(MemberKind::Method),
            "parameterizedproperty" => Value::MemberType(MemberKind::ParameterizedProperty),
            _ => Value::Enum(
                "System.Management.Automation.PSMemberTypes",
                match folded.as_str() {
                    "all" => 16383,
                    "methods" => 448,
                    "property" => 4,
                    "properties" => 8223,
                    "noteproperty" => 8,
                    "scriptmethod" => 256,
                    "codemethod" => 128,
                    "aliasproperty" => 1,
                    "codeproperty" => 2,
                    "scriptproperty" => 16,
                    "propertyset" => 32,
                    "memberset" => 1024,
                    "event" => 2048,
                    "dynamic" => 4096,
                    "inferredproperty" => 8192,
                    _ => return Err(Error::Unsupported(span)),
                },
            ),
        },
        ("runtime.serialization.streamingcontextstates", _) => {
            Value::Int32(match folded.as_str() {
                "all" => 255,
                "crossprocess" => 1,
                "crossmachine" => 2,
                "file" => 4,
                "persistence" => 8,
                "remoting" => 16,
                "other" => 32,
                "clone" => 64,
                "crossappdomain" => 128,
                _ => return Err(Error::Unsupported(span)),
            })
        }
        _ => return Err(Error::Unsupported(span)),
    };
    Ok(value)
}

pub(crate) fn cast(name: &str, value: &Value, span: Span) -> Option<Result<Value, Error>> {
    let result = match (short(name).as_str(), value) {
        ("cultureinfo" | "globalization.cultureinfo", Value::String(s)) => {
            Some(Value::Culture(s.clone()))
        }
        ("text.rune", _) => rune(value).map(Value::Rune),
        ("type", Value::String(s)) => return Some(literal(s, span)),
        ("management.automation.actionpreference", _) => {
            return Some(crate::commands::cast_action(value, span));
        }
        _ if enumeration(name).is_some() => {
            data::scalar_string(value).and_then(|s| enum_value(name, &s))
        }
        _ => return None,
    };
    Some(result.ok_or_else(|| Error::Invocation {
        span,
        id: "InvalidCastFromStringToEnum",
        message: format!("Cannot convert value to type \"{name}\"."),
    }))
}

fn rune(v: &Value) -> Option<char> {
    if let Value::String(s) = v {
        let mut chars = s.chars();
        let first = chars.next()?;
        return chars.next().is_none().then_some(first);
    }
    char::from_u32(u32::try_from(data::integer(v)?).ok()?)
}

pub(crate) fn construct(
    frame: &mut Frame<'_>,
    name: &str,
    key: &str,
    args: &[Value],
    span: Span,
) -> Result<Value, Error> {
    let new = key.eq_ignore_ascii_case("new");
    let missing = || Error::Invocation {
        span,
        id: "MethodCountCouldNotFindBest",
        message: invoke::count_error(key, args.len()),
    };
    if new && name.ends_with(']') {
        return data::new_array(frame, name, args, span);
    }
    match (short(name).as_str(), args) {
        ("cultureinfo" | "globalization.cultureinfo", [Value::String(s)])
            if new || key.eq_ignore_ascii_case("GetCultureInfo") =>
        {
            Ok(Value::Culture(s.clone()))
        }
        ("text.rune", [v]) if new => rune(v).map(Value::Rune).ok_or_else(missing),
        ("text.rune", [Value::Char(a), Value::Char(b)]) if new => char::decode_utf16([*a, *b])
            .next()
            .and_then(Result::ok)
            .filter(|c| c.len_utf16() == 2)
            .map(Value::Rune)
            .ok_or_else(missing),
        ("runtime.serialization.streamingcontext", [v]) if new => data::integer(v)
            .and_then(|n| i32::try_from(n).ok())
            .map(Value::StreamingContext)
            .ok_or_else(missing),
        ("runtime.serialization.formatterconverter", []) if new => Ok(Value::FormatterConverter),
        (
            "runtime.serialization.serializationinfo",
            [Value::Type(t), Value::FormatterConverter],
        ) if new => Ok(Value::Object(frame.serialization_info(t.clone()))),
        ("ref", [v]) if new => frame
            .reference(v.clone())
            .map(Value::Object)
            .map_err(|_| missing()),
        _ => Err(missing()),
    }
}
