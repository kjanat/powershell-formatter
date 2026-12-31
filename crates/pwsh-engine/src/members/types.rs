//! Typed operands for overloaded methods. Only adapters owned by the native
//! engine are constructed here. No host type loading or execution is involved.
pub(crate) use super::calendar::secondary_text;
pub(crate) use super::scalars::date_string;
use super::*;
use crate::data;
use crate::data::Argument as _;
use pwsh_runtime::EnumValue;
use pwsh_runtime::Order;
use pwsh_runtime::StringComparer;
use pwsh_runtime::TypeModifiers;
use pwsh_runtime::TypeRef;
use pwsh_runtime::enums::EnumKind;
use pwsh_runtime::enums::NativeEnum;
use pwsh_runtime::enums::StreamingContextStates;
use pwsh_runtime::enums::StringComparison;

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
        "System.Numerics.BigInteger" => "bigint",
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
        "System.Uri" => "uri",
        "System.Type" => "type",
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

pub(crate) fn comparer_type(mode: &pwsh_runtime::StringComparer) -> &'static str {
    match mode.mode() {
        StringComparison::Ordinal => "System.OrdinalCaseSensitiveComparer",
        StringComparison::OrdinalIgnoreCase => "System.OrdinalIgnoreCaseComparer",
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

fn enum_kind(name: &str) -> Option<EnumKind> {
    let name = match short(name).as_str() {
        "normalizationform" => "Text.NormalizationForm",
        "psmembertypes" => "Management.Automation.PSMemberTypes",
        "actionpreference" => "Management.Automation.ActionPreference",
        _ => name,
    };
    EnumKind::resolve(name)
}

/// Convert a script value to System.Type. Numeric operands are converted
/// through their text, while enum values follow IConvertible.ToType.
pub(crate) fn convert_type(frame: &Frame<'_>, value: Value, span: Span) -> Result<Value, Error> {
    match &value {
        Value::Type(_) | Value::TypeSignature(_) | Value::Null => return Ok(value),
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
        Value::Char(_) | Value::Boolean(_) | Value::DateTime(_) | Value::Enum(..)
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
        if let Some(modifiers) = data::array_suffix(&suffix) {
            let element = TypeRef::try_from(simple_literal(base.trim_end(), span)?)
                .map_err(|_| Error::Unsupported(span))?;
            return array_literal(element, modifiers, span).map(Value::from);
        }
    }
    simple_literal(name, span)
}

// Both simple and generic type literals pass through the same CLR
// modifier checks, including invalid elements nested in a jagged array.
pub(super) fn array_literal(
    element: TypeRef,
    modifiers: TypeModifiers,
    span: Span,
) -> Result<TypeRef, Error> {
    let Some(&first) = modifiers.as_slice().first() else {
        return Ok(element);
    };
    element.with_modifiers(modifiers).map_err(|error| {
        if error != pwsh_runtime::SignatureError::InvalidModifier {
            return Error::Unsupported(span);
        }
        let name = match &element {
            TypeRef::Named(n) => display_type(n),
            TypeRef::Signature(s) => s.to_string(),
        };
        let reason = if name == "System.Void" { "System.Void" } else { "ByRef-like" };
        let Ok(owner)=element.assembly() else {return Error::Unsupported(span)};
        let assembly=owner.name();
        Error::Invocation {
            span,
            id: "System.TypeLoadException",
            message: format!(
                "Could not create array type '{name}{first}' from assembly '{assembly}' because the element type is {reason}."
            ),
        }
    })
}

fn simple_literal(name: &str, span: Span) -> Result<Value, Error> {
    let ty = match short(name).as_str() {
        "hashtable" | "collections.hashtable" => "Collections.Hashtable".into(),
        "nullstring" | "management.automation.language.nullstring" => {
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
            None => return reflection::literal(name, span),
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
    if let Some(v) = enum_kind(name).and_then(|kind| kind.parse(key)) {
        return Ok(Value::Enum(v));
    }
    let folded = key.to_ascii_lowercase();
    let value = match (short(name).as_str(), folded.as_str()) {
        ("nullstring" | "management.automation.language.nullstring", "value") => Value::NullString,
        ("string", "empty") => string(""),
        ("double", "nan") => Value::Double(f64::NAN),
        ("double", "positiveinfinity") => Value::Double(f64::INFINITY),
        ("double", "negativeinfinity") => Value::Double(f64::NEG_INFINITY),
        ("single" | "float", "nan") => Value::Single(f32::NAN),
        ("single" | "float", "positiveinfinity") => Value::Single(f32::INFINITY),
        ("single" | "float", "negativeinfinity") => Value::Single(f32::NEG_INFINITY),
        ("cultureinfo" | "globalization.cultureinfo", "invariantculture") => {
            Value::Culture(pwsh_runtime::invariant_culture_info())
        }
        ("cultureinfo" | "globalization.cultureinfo", "currentuiculture") => {
            Value::Culture(pwsh_runtime::current_ui_culture_info())
        }
        ("cultureinfo" | "globalization.cultureinfo", "currentculture") => {
            Value::Culture(pwsh_runtime::current_culture_info())
        }
        ("stringcomparer", _) => Value::Comparer(
            StringComparison::named(key)
                .ok_or(Error::Unsupported(span))?
                .into(),
        ),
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
        _ if let Some(kind) = enum_kind(name) => data::scalar_string(value)
            .and_then(|s| kind.parse(&s))
            .map(Value::Enum),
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
    char::from_u32(v.integer_as::<u32>()?)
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

fn create_comparer(
    frame: &mut Frame<'_>,
    source: &Value,
    options: &Value,
    span: Span,
) -> Result<Value, Error> {
    let exception = |id, detail: &str| Error::Invocation {
        span,
        id,
        message: invoke::call_error("Create", 2, detail),
    };
    // The bool and CompareOptions overloads rank equally for integer and
    // foreign enum arguments. String, char and floating operands bind bool.
    let flags = match options {
        Value::Enum(EnumValue::CompareOptions(flags)) => Some(*flags),
        Value::Enum(_)
        | Value::Int16(_)
        | Value::Int32(_)
        | Value::Int64(_)
        | Value::Byte(_)
        | Value::SByte(_)
        | Value::UInt16(_)
        | Value::UInt32(_)
        | Value::UInt64(_) => return Err(Error::Invocation {
            span,
            id: "MethodCountCouldNotFindBest",
            message:
                r#"Multiple ambiguous overloads found for "Create" and the argument count: "2"."#
                    .into(),
        }),
        _ => None,
    };
    let invalid = |detail: String| {
        let text = diagnostic_text(frame, source, span);
        Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "culture", with value: "{text}", for "Create" to type "System.Globalization.CultureInfo": "Cannot convert value "{text}" to type "System.Globalization.CultureInfo". Error: "{detail}"""#
            ),
        }
    };
    let name = match source {
        Value::Null | Value::AutomationNull => return Err(exception("ArgumentNullException", "Value cannot be null. (Parameter 'culture')")),
        Value::Culture(c) => c.name(),
        Value::String(name) => calendar::culture_info(name, true).ok_or_else(|| invalid(format!("Culture is not supported. (Parameter 'name')\n{name} is an invalid culture identifier.")))?.name(),
        Value::Boolean(_) => return Err(invalid("Invalid cast from 'System.Boolean' to 'System.Globalization.CultureInfo'.".into())),
        _ if let Some(id) = source.integer_as::<i32>() => calendar::culture_by_lcid(id).ok_or_else(||invalid(format!("Culture is not supported. (Parameter 'culture')\n{id} (0x{id:04x}) is an invalid culture identifier.")))?.into(),
        _ => return Err(invalid(format!("Invalid cast from '{}' to 'System.Globalization.CultureInfo'.", type_name(frame,source,span)?)))
    };
    Ok(Value::Comparer(match flags {
        Some(flags) => StringComparer::with_options(&name, flags).ok_or_else(|| {
            exception(
                "ArgumentException",
                "Value of flags is invalid. (Parameter 'options')",
            )
        })?,
        None => StringComparer::for_culture(&name, options.boolean(frame, span)?),
    }))
}

fn dictionary(
    frame: &mut Frame<'_>,
    order: Order,
    args: &[Value],
    span: Span,
    missing: impl Fn() -> Error,
) -> Result<Value, Error> {
    use pwsh_runtime::DictionaryComparer;
    let exception = |id, detail: String| Error::Invocation {
        id,
        span,
        message: invoke::call_error(".ctor", args.len(), &detail),
    };
    let mut pairs = Vec::new();
    let (capacity, comparer) = match args {
        [] => (0, None),
        [c @ Value::Comparer(_)] => (0, Some(c)),
        [Value::Null] if order == Order::Ordered => (0, None),
        [Value::Null] => {
            return Err(Error::Invocation {
                id: "MethodCountCouldNotFindBest",
                span,
                message:
                    r#"Multiple ambiguous overloads found for "new" and the argument count: "1"."#
                        .into(),
            });
        }
        [Value::Int32(n), rest @ ..] if rest.len() <= 1 => (*n, rest.first()),
        [Value::Object(source), rest @ ..] if order == Order::Unordered && rest.len() <= 1 => {
            let Object::Dictionary(d) = frame
                .inspect(*source)
                .map_err(|_| Error::InvalidArgumentHandle)?
            else {
                return Err(missing());
            };
            crate::limits::array::<(Value, Value)>(frame, d.entries().len(), span)?;
            pairs.extend(d.entries().map(|(k, v)| (k.clone(), v.clone())));
            (
                i32::try_from(pairs.len()).map_err(|_| missing())?,
                rest.first(),
            )
        }
        _ => return Err(missing()),
    };
    let comparer = match comparer {
        None | Some(Value::Null) => DictionaryComparer::Default,
        Some(Value::Comparer(source)) => {
            DictionaryComparer::new(source.clone()).ok_or(Error::Unsupported(span))?
        }
        _ => return Err(missing()),
    };
    if order == Order::Ordered {
        return Ok(Value::Object(
            frame.ordered_dictionary_with_capacity(comparer, capacity),
        ));
    }
    let capacity = usize::try_from(capacity).map_err(|_| {
        exception(
            "ArgumentOutOfRangeException",
            data::capacity_error(capacity),
        )
    })?;
    let h = frame.dictionary_with_comparer(order, comparer);
    frame.set_initial_capacity(h,capacity).map_err(|_|exception("ArgumentException",
        "Hashtable's capacity overflowed and went negative. Check load factor, capacity and the current size of the table. (Parameter 'capacity')".into()
    ))?;
    // Hashtable(IDictionary) enumerates into a new store and rejects keys
    // that compare equal under the new comparer. Clone retains the old one.
    for (i, (key, value)) in pairs.into_iter().enumerate() {
        if let Ok(Object::Dictionary(d)) = frame.inspect(h)
            && let Some(original) = d.original_key(frame.key(&key))
        {
            return Err(exception(
                "ArgumentException",
                format!(
                    "Item has already been added. Key in dictionary: '{}'  Key being added: '{}'",
                    diagnostic_text(frame, original, span),
                    diagnostic_text(frame, &key, span)
                ),
            ));
        }
        if frame.execution_limits().heap_bytes.is_some()
            && let Ok(Object::Dictionary(d)) = frame.inspect(h)
        {
            crate::limits::dictionary_key_insert(frame, d, &key, span)?;
        }
        frame
            .insert_key(h, i, key, value)
            .map_err(|e| invoke::runtime_error(e, &exception))?;
    }
    Ok(Value::Object(h))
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
    if new {
        let order = match short(name).as_str() {
            "hashtable" | "collections.hashtable" => Some(Order::Unordered),
            "ordered" | "collections.specialized.ordereddictionary" => Some(Order::Ordered),
            _ => None,
        };
        if let Some(order) = order {
            return dictionary(frame, order, args, span, missing);
        }
    }
    if new && name.ends_with(']') {
        return data::new_array(frame, name, args, span);
    }
    match (short(name).as_str(), args) {
        ("stringcomparer", [source, options]) if key.eq_ignore_ascii_case("Create") => {
            create_comparer(frame, source, options, span)
        }
        ("stringcomparer", [value]) if key.eq_ignore_ascii_case("FromComparison") => {
            let exception = |id, detail: String| Error::Invocation {
                span,
                id,
                message: invoke::call_error("FromComparison", 1, &detail),
            };
            let mode = strings::enum_argument::<StringComparison>(
                frame,
                value,
                span,
                "FromComparison",
                "comparisonType",
                &exception,
                || Error::Invocation {
                    span,
                    id: "MethodArgumentConversionInvalidCastArgument",
                    message: format!(
                        r#"Cannot convert argument "comparisonType", with value: "", for "FromComparison" to type "System.StringComparison": "Cannot convert null to type "System.StringComparison" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{}".""#,
                        StringComparison::NAMES.join(",")
                    ),
                },
            )?;
            Ok(Value::Comparer(mode.into()))
        }
        ("stringcomparer", _)
            if key.eq_ignore_ascii_case("Create") || key.eq_ignore_ascii_case("FromComparison") =>
        {
            Err(missing())
        }
        ("cultureinfo" | "globalization.cultureinfo", [Value::String(s)])
            if new || key.eq_ignore_ascii_case("GetCultureInfo") =>
        {
            let method = if new { ".ctor" } else { "GetCultureInfo" };
            let c = culture(s, new, Some((method, 1)), span)?;
            Ok(Value::Culture(if new {
                c
            } else {
                if frame.execution_limits().heap_bytes.is_some() {
                    crate::limits::heap(frame, frame.cached_culture_growth(&c), span)?;
                }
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
                Value::Enum(EnumValue::StreamingContextStates(state)) => *state,
                _ => v
                    .integer_as::<i32>()
                    .and_then(|n| StreamingContextStates::try_from(n).ok())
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
        ("runtime.serialization.serializationinfo", [ty, Value::Object(h)])
            if new
                && matches!(frame.inspect(*h), Ok(Object::FormatterConverter))
                && let Ok(ty) = pwsh_runtime::TypeRef::try_from(ty) =>
        {
            Ok(Value::Object(frame.serialization_info(ty)))
        }
        ("ref", [v]) if new => frame
            .reference(v.clone())
            .map(Value::Object)
            .map_err(|_| missing()),
        _ => Err(missing()),
    }
}

fn generic_base(name: &str) -> &str {
    // List`1+Enumerator retains its declaring type's arity. Only an
    // arity suffix on the final component is replaced by [arguments].
    name.rsplit_once('`')
        .filter(|(_, arity)| !arity.is_empty() && arity.bytes().all(|b| b.is_ascii_digit()))
        .map_or(name, |(base, _)| base)
}
// Interned constructed arguments use the same accelerators as their
// graph equivalents. Only the finite catalogue is traversed here.
pub(super) fn argument_text(name: &str) -> String {
    let mut inner = name;
    while let Some((base, _)) = pwsh_runtime::TypeModifier::split_last(inner) {
        inner = base;
    }
    if let Some(id) = pwsh_runtime::TypeId::lookup(inner)
        && !id.is_generic_definition()
        && let Some(definition) = id.definition()
    {
        let args = id
            .arguments()
            .iter()
            .map(|arg| argument_text(arg))
            .collect::<Vec<_>>();
        return format!(
            "{}[{}]{}",
            generic_base(definition.name()),
            args.join(","),
            &name[inner.len()..]
        );
    }
    type_text(name)
}

// PowerShell spells generic type arguments using accelerators. Count each
// shared signature once, then emit the requested text in one traversal.
pub(crate) fn signature_text(
    frame: &Frame<'_>,
    root: &pwsh_runtime::TypeSignature,
    span: Span,
) -> Result<Option<String>, Error> {
    if root.definition().is_none() {
        return if root.modifiers().array_rank().is_some() {
            Ok(None)
        } else {
            Ok(Some(String::new()))
        };
    }
    // Cached structural hashes make lookup independent of expanded size.
    let mut sizes = std::collections::HashMap::new();
    let mut stack = vec![(root, false)];
    while let Some((sig, visited)) = stack.pop() {
        if sizes.contains_key(sig) {
            continue;
        }
        if !visited {
            stack.push((sig, true));
            for value in sig.parameters() {
                if let TypeRef::Signature(child) = value {
                    if child.definition().is_none() {
                        return Ok(None);
                    }
                    stack.push((child, false));
                }
            }
            continue;
        }
        let mut units = generic_base(sig.definition().unwrap())
            .encode_utf16()
            .count()
            + sig.suffix().len()
            + sig.parameters().len().max(1)
            + 1;
        for value in sig.parameters() {
            let count = match value {
                TypeRef::Signature(child) => sizes[child],
                TypeRef::Named(name) => argument_text(name).encode_utf16().count(),
            };
            units = units.saturating_add(count);
        }
        crate::limits::string(frame, units, span)?;
        sizes.insert(sig, units);
    }
    crate::limits::heap_text(frame, sizes[root], span)?;
    let mut out = String::with_capacity(sizes[root]);
    let mut stack = vec![(root, 0)];
    while let Some((sig, i)) = stack.pop() {
        if i == 0 {
            out.push_str(generic_base(sig.definition().unwrap()));
            out.push('[');
        }
        let Some(arg) = sig.parameter(i) else {
            out.push(']');
            out.push_str(sig.suffix());
            continue;
        };
        if i > 0 {
            out.push(',');
        }
        stack.push((sig, i + 1));
        match arg {
            TypeRef::Signature(child) => stack.push((child, 0)),
            TypeRef::Named(name) => out.push_str(&argument_text(name)),
        }
    }
    Ok(Some(out))
}
