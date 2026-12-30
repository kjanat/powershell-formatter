//! Typed operands for overloaded methods. Only adapters owned by the native
//! engine are constructed here. No host type loading or execution is involved.
pub(crate) use super::calendar::secondary_text;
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
    if let Some(parameter) = reflection::parameter_name(name) {
        return parameter.to_owned();
    }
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

fn culture(
    name: &str,
    overrides: bool,
    site: Option<(&str, usize)>,
    span: Span,
) -> Result<pwsh_runtime::CultureInfo, Error> {
    calendar::culture_info(name, overrides).ok_or_else(|| {
        let detail = format!(
            "Culture is not supported. (Parameter 'name')\n{name} is an invalid culture identifier."
        );
        let (id, message) = if let Some((method, count)) = site {
            (
                "CultureNotFoundException",
                invoke::call_error(method, count, &detail),
            )
        } else {
            let target = "System.Globalization.CultureInfo";
            let message =
                format!(r#"Cannot convert value "{name}" to type "{target}". Error: "{detail}""#);
            ("InvalidCastConstructorException", message)
        };
        Error::Invocation { span, id, message }
    })
}

pub(super) fn enumeration(name: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match short(name).as_str() {
        "stringcomparison" => ("StringComparison", COMPARISON),
        "stringsplitoptions" => ("StringSplitOptions", OPTIONS),
        "text.normalizationform" | "normalizationform" => ("NormalizationForm", FORMS),
        "typecode" => ("TypeCode", CODES),
        "dayofweek" => (
            "DayOfWeek",
            &[
                "Sunday",
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
            ],
        ),
        "globalization.culturetypes" => (
            "System.Globalization.CultureTypes",
            &[
                "",
                "NeutralCultures",
                "SpecificCultures",
                "",
                "InstalledWin32Cultures",
                "",
                "",
                "AllCultures",
                "UserCustomCulture",
                "NeutralCultures, UserCustomCulture",
                "SpecificCultures, UserCustomCulture",
            ],
        ),
        "datetimekind" => ("DateTimeKind", &["Unspecified", "Utc", "Local"]),
        "management.automation.actionpreference" => {
            (crate::commands::ACTION_TYPE, crate::commands::ACTION_NAMES)
        }
        _ => return None,
    })
}

pub(crate) fn enum_name(ty: &str, n: i32) -> Option<&'static str> {
    if ty == "System.Globalization.CompareOptions" {
        return ["None", "IgnoreCase"].get(n as usize).copied();
    }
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

/// Convert a script value to System.Type. Numeric operands are converted
/// through their text, while enum values follow IConvertible.ToType.
pub(crate) fn convert_type(frame: &Frame<'_>, value: Value, span: Span) -> Result<Value, Error> {
    match &value {
        Value::Type(_) | Value::Null => return Ok(value),
        Value::AutomationNull => return Ok(Value::Null),
        Value::String(s) => {
            if let Ok(ty) = literal(s, span) {
                return Ok(ty);
            }
        }
        _ => {}
    }
    let text = diagnostic_text(frame, &value, span);
    let source = type_name(frame, &value, span)?;
    let (id, message) = if value.scalar_type().is_some()
        && !matches!(value, Value::Char(_) | Value::Boolean(_))
    {
        (
            "InvalidCastFromStringToType",
            format!(
                r#"Cannot convert the "{text}" value of type "System.String" to type "System.Type"."#
            ),
        )
    } else if matches!(
        value,
        Value::Char(_)
            | Value::Boolean(_)
            | Value::DateTime(_)
            | Value::Enum(..)
            | Value::TypeCode(_)
            | Value::MemberType(_)
    ) || reflection::assignable(&source, "System.IConvertible")
    {
        (
            "InvalidCastIConvertible",
            format!(
                r#"Cannot convert value "{text}" to type "System.Type". Error: "Invalid cast from '{source}' to 'System.Type'.""#
            ),
        )
    } else {
        (
            "ConvertToFinalInvalidCastException",
            format!(
                r#"Cannot convert the "{text}" value of type "{source}" to type "System.Type"."#
            ),
        )
    };
    Err(Error::Invocation { span, id, message })
}

pub(crate) fn literal(name: &str, span: Span) -> Result<Value, Error> {
    let name = name.trim();
    if let Some((base, suffix)) = name.split_once('[') {
        let suffix: String = std::iter::once('[')
            .chain(suffix.chars())
            .filter(|c| !c.is_whitespace())
            .collect();
        let mut rest = suffix.as_str();
        while let Some((inner, _)) = pwsh_runtime::split_array_type(rest) {
            rest = inner;
        }
        if rest.is_empty()
            && let Value::Type(element) = simple_literal(base.trim_end(), span)?
        {
            return Ok(Value::Type(format!("{element}{suffix}").into()));
        }
    }
    simple_literal(name, span)
}

fn simple_literal(name: &str, span: Span) -> Result<Value, Error> {
    let ty = match short(name).as_str() {
        "hashtable" | "collections.hashtable" => "Collections.Hashtable".into(),
        "management.automation.language.nullstring" => {
            "Management.Automation.Language.NullString".into()
        }
        "array" => "Array".into(),
        "enum" => "Enum".into(),
        "uri" => "Uri".into(),
        "typecode" => "TypeCode".into(),
        "text.normalizationform" => "Text.NormalizationForm".into(),
        "datetime" => "DateTime".into(),
        "timespan" => "TimeSpan".into(),
        "dateonly" => "DateOnly".into(),
        "timeonly" => "TimeOnly".into(),
        "dayofweek" => "DayOfWeek".into(),
        "globalization.culturetypes" => "Globalization.CultureTypes".into(),
        "globalization.datetimeformatinfo" => "Globalization.DateTimeFormatInfo".into(),
        "globalization.numberformatinfo" => "Globalization.NumberFormatInfo".into(),
        "globalization.calendar" => "Globalization.Calendar".into(),
        "datetimekind" => "DateTimeKind".into(),
        "cultureinfo" | "globalization.cultureinfo" => "Globalization.CultureInfo".into(),
        "stringcomparison" => "StringComparison".into(),
        "management.automation.actionpreference" => "Management.Automation.ActionPreference".into(),
        "stringsplitoptions" => "StringSplitOptions".into(),
        "text.rune" => "Text.Rune".into(),
        _ => match data::type_name(name) {
            Some(ty) => ty,
            None => return reflection::literal(name).ok_or(Error::Unsupported(span)),
        },
    };
    Ok(Value::Type(format!("System.{ty}").into()))
}

pub(crate) fn static_field(
    frame: &mut Frame<'_>,
    name: &str,
    key: &str,
    span: Span,
) -> Result<Value, Error> {
    if key.eq_ignore_ascii_case("EmptyTypes") && short(name) == "type" {
        return frame
            .typed_array("Type", vec![0], Vec::new())
            .map(Value::Object)
            .map_err(|_| Error::Unsupported(span));
    }
    static_value(name, key, span)
}

pub(crate) fn static_value(name: &str, key: &str, span: Span) -> Result<Value, Error> {
    if matches!(
        short(name).as_str(),
        "datetime" | "dateonly" | "timeonly" | "timespan"
    ) {
        return calendar::construct(&short(name), key, &[]).ok_or(Error::Unsupported(span));
    }
    if key.eq_ignore_ascii_case("MaxValue") {
        return data::max_value(name, span);
    }
    if short(name) == "runtime.serialization.streamingcontextstates" {
        if key.eq_ignore_ascii_case("All") {
            return Ok(serialization::state(255));
        }
        if let Some(i) = serialization::FLAGS
            .iter()
            .position(|v| v.eq_ignore_ascii_case(key))
        {
            return Ok(serialization::state(1 << i));
        }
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
            Value::Culture(pwsh_runtime::CultureInfo::new("", true, false))
        }
        ("cultureinfo" | "globalization.cultureinfo", "currentculture") => {
            Value::Culture(pwsh_runtime::CultureInfo::new("en-US", true, true))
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
        _ => return reflection::static_value(name, key).ok_or(Error::Unsupported(span)),
    };
    Ok(value)
}

pub(crate) fn cast(
    frame: &mut Frame<'_>,
    name: &str,
    value: &Value,
    span: Span,
) -> Option<Result<Value, Error>> {
    let result = match (short(name).as_str(), value) {
        (ty @ ("datetime" | "timespan"), _) => {
            return Some(calendar::cast(frame, ty, value, span));
        }
        ("cultureinfo" | "globalization.cultureinfo", Value::String(s)) => {
            return Some(culture(s, true, None, span).map(Value::Culture));
        }
        ("text.rune", _) => rune(value).map(Value::Rune),
        (
            "reflection.bindingflags"
            | "reflection.membertypes"
            | "reflection.callingconventions"
            | "reflection.typeattributes",
            Value::String(s),
        ) => reflection::static_value(name, s),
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
    construct_with_capture(frame, name, key, args, span, |_, _, _| None)
}

pub(crate) fn construct_with_capture(
    frame: &mut Frame<'_>,
    name: &str,
    key: &str,
    args: &[Value],
    span: Span,
    capture: impl FnOnce(&mut Frame<'_>, usize, &Value) -> Option<Handle>,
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
            let method = if new { ".ctor" } else { "GetCultureInfo" };
            let c = culture(s, new, Some((method, 1)), span)?;
            Ok(Value::Culture(if new {
                c
            } else {
                frame.cached_culture(&c)
            }))
        }
        (
            "cultureinfo" | "globalization.cultureinfo",
            [Value::String(s), Value::Boolean(overrides)],
        ) if new => culture(s, *overrides, Some((".ctor", 2)), span).map(Value::Culture),
        (ty @ ("datetime" | "timeonly" | "dateonly" | "timespan"), _) => {
            calendar::construct(ty, key, args).ok_or_else(|| {
                if new && ty == "datetime" {
                    calendar::constructor_error(args, span)
                } else {
                    missing()
                }
            })
        }
        ("text.rune", [v]) if new => rune(v).map(Value::Rune).ok_or_else(missing),
        ("text.rune", [Value::Char(a), Value::Char(b)]) if new => char::decode_utf16([*a, *b])
            .next()
            .and_then(Result::ok)
            .filter(|c| c.len_utf16() == 2)
            .map(Value::Rune)
            .ok_or_else(missing),
        ("runtime.serialization.streamingcontext", [v, rest @ ..]) if new && rest.len() <= 1 => {
            let state = match v {
                Value::Enum(serialization::STATES, state) => *state,
                _ => data::integer(v)
                    .and_then(|n| i32::try_from(n).ok())
                    .ok_or_else(missing)?,
            };
            let Some(payload) = rest.first() else {
                return Ok(Value::StreamingContext(state));
            };
            // Handles and reference-counted values already carry identity.
            // Preserve a variable's current box for inline value types.
            let cell = match payload {
                Value::Object(_)
                | Value::Null
                | Value::String(_)
                | Value::Utf16(_)
                | Value::Type(_)
                | Value::Culture(_)
                | Value::CultureComponent(_)
                | Value::Metadata(_)
                | Value::Comparer(_)
                | Value::NullString
                | Value::AutomationNull => None,
                _ => capture(frame, 1, payload),
            };
            match cell {
                Some(h) => frame.streaming_context_from_cell(state, h),
                None => frame.streaming_context(state, payload.clone()),
            }
            .map(Value::Object)
            .map_err(|_| missing())
        }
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
