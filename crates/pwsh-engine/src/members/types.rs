//! Typed operands for overloaded methods. Only adapters owned by the native
//! engine are constructed here. No host type loading or execution is involved.
pub(crate) use super::scalars::date_string;
pub(crate) use super::scalars::member_string;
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

/// Type accelerators are used when converting a Type to a string and
/// synthesizing array signatures. Type.ToString() itself keeps the CLR name.
pub(crate) fn type_text(name: &str) -> String {
    let (base, suffix) = name.split_at(name.find('[').unwrap_or(name.len()));
    let alias = match base {
        "System.Boolean" => "bool",
        "System.Byte" => "byte",
        "System.SByte" => "sbyte",
        "System.Int16" => "short",
        "System.UInt16" => "ushort",
        "System.Int32" => "int",
        "System.UInt32" => "uint",
        "System.Int64" => "long",
        "System.UInt64" => "ulong",
        "System.Single" => "float",
        "System.Double" => "double",
        "System.Decimal" => "decimal",
        "System.Char" => "char",
        "System.String" => "string",
        "System.DateTime" => "datetime",
        "System.Array" => "array",
        "System.Collections.Hashtable" => "hashtable",
        "System.Collections.Specialized.OrderedDictionary" => "ordered",
        "System.Globalization.CultureInfo" => "cultureinfo",
        "System.Management.Automation.Language.NullString" => "NullString",
        "System.Management.Automation.PSReference" => "ref",
        // The nonpublic CLR types returned by GetType() require assembly
        // qualification for PowerShell to resolve them by name.
        "System.RuntimeType"
        | "System.OrdinalCaseSensitiveComparer"
        | "System.OrdinalIgnoreCaseComparer"
        | "System.CultureAwareComparer" => {
            return format!("{name}{}", catalog::CORE);
        }
        _ => return name.to_owned(),
    };
    format!("{alias}{suffix}")
}

pub(crate) fn comparer_type(mode: &str) -> &'static str {
    match mode {
        "Ordinal" => "System.OrdinalCaseSensitiveComparer",
        "OrdinalIgnoreCase" => "System.OrdinalIgnoreCaseComparer",
        _ => "System.CultureAwareComparer",
    }
}

// CultureInfo uses lowercase languages, title-case script subtags, and
// uppercase regions. Normalize before storage so equality and hashing agree.
fn culture(name: &str) -> Value {
    let mut canonical = name.to_ascii_lowercase();
    let mut rest = canonical.as_mut_str();
    while let Some(i) = rest.find('-') {
        rest = &mut rest[i + 1..];
        let len = rest.find('-').unwrap_or(rest.len());
        let part = &mut rest[..len];
        if part.len() == 4 && part.is_ascii() {
            part[..1].make_ascii_uppercase();
        } else {
            part.make_ascii_uppercase();
        }
    }
    Value::Culture(canonical.into())
}

fn enumeration(name: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match short(name).as_str() {
        "stringcomparison" => ("StringComparison", COMPARISON),
        "stringsplitoptions" => ("StringSplitOptions", OPTIONS),
        "text.normalizationform" | "normalizationform" => ("NormalizationForm", FORMS),
        "typecode" => ("TypeCode", CODES),
        "datetimekind" => ("DateTimeKind", &["Unspecified", "Utc", "Local"]),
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
        "datetimekind" => "DateTimeKind".into(),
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
        ("cultureinfo" | "globalization.cultureinfo", Value::String(s)) => Some(culture(s)),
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
            Ok(culture(s))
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
        ("runtime.serialization.formatterconverter", []) if new => {
            Ok(Value::Object(frame.formatter_converter()))
        }
        ("runtime.serialization.serializationinfo", [Value::Type(t), Value::Object(h)])
            if new && matches!(frame.inspect(*h), Ok(Object::FormatterConverter)) =>
        {
            Ok(Value::Object(frame.serialization_info(t.clone())))
        }
        ("ref", [v]) if new => frame
            .reference(v.clone())
            .map(Value::Object)
            .map_err(|_| missing()),
        _ => Err(missing()),
    }
}
