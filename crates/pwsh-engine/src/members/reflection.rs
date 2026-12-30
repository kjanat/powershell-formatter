//! Native System.Type reflection over a closed set of generated CLR metadata.
//! Resolved members describe their defining type and metadata token. No
//! reflective operation loads an assembly or calls into a host runtime.
use super::binding::Param;
use super::*;
use crate::data;
use pwsh_runtime::Metadata;
use pwsh_runtime::MetadataSequence;
use pwsh_runtime::Output;
use std::borrow::Cow;
use std::rc::Rc;
mod catalog;
mod generics;
use catalog::Type;
#[cfg(test)]
pub(super) mod coverage;
mod invoke_member;
mod search;
mod shape;
pub(super) use shape::assignable;
pub(super) use shape::parameter_name;
use shape::*;
mod properties;
use properties::attribute_values;
pub(super) use properties::property;

pub(super) fn sequence_type(kind: MetadataSequence) -> String {
    match kind {
        MetadataSequence::DeclaredMethods => {
            "System.Reflection.TypeInfo+<GetDeclaredMethods>d__10".into()
        }
        MetadataSequence::DeclaredNestedTypes => {
            "System.Reflection.TypeInfo+<get_DeclaredNestedTypes>d__22".into()
        }
        MetadataSequence::CustomAttributes => format!(
            "System.Collections.ObjectModel.ReadOnlyCollection`1[[System.Reflection.CustomAttributeData{}]]",
            super::catalog::CORE
        ),
    }
}
fn sequence(
    frame: &mut Frame<'_>,
    kind: MetadataSequence,
    values: Vec<Value>,
    span: Span,
) -> Result<Value, Error> {
    frame
        .metadata_sequence(kind, values)
        .map(Value::Object)
        .map_err(|_| Error::Unsupported(span))
}

fn parts(s: &str) -> impl Iterator<Item = &str> {
    s.split('|').filter(|s| !s.is_empty())
}
fn encode(name: &str) -> Cow<'_, str> {
    if name.contains(", Version=") {
        name.replace(super::catalog::CORE, "@C")
            .replace(super::catalog::AUTOMATION, "@P")
            .into()
    } else {
        Cow::Borrowed(name)
    }
}
fn ty(name: &str) -> Value {
    if name.is_empty() {
        Value::Null
    } else {
        Value::Type(expand_type(name).into())
    }
}
fn metadata(class: &str, text: &str, name: Option<&str>, owner: Option<&str>, token: i32) -> Value {
    Value::Metadata(Rc::new(Metadata {
        type_name: class.into(),
        text: text.into(),
        name: name.map(Into::into),
        owner: owner.map(Into::into),
        token,
    }))
}
fn array(
    frame: &mut Frame<'_>,
    element: &str,
    items: Vec<Value>,
    span: Span,
) -> Result<Value, Error> {
    frame
        .typed_array(element, vec![items.len()], items)
        .map(Value::Object)
        .map_err(|_| Error::Unsupported(span))
}
fn types_array(frame: &mut Frame<'_>, names: &str, span: Span) -> Result<Value, Error> {
    array(frame, "Type", parts(names).map(ty).collect(), span)
}
pub(super) fn literal(name: &str) -> Option<Value> {
    if name.eq_ignore_ascii_case("ref") {
        return Some(ty("System.Management.Automation.PSReference"));
    }
    if name.contains('[') {
        return generics::literal(name);
    }
    let found = if let Some((full, assembly)) = name.split_once(',') {
        let found = catalog::find(full.trim_end())?;
        let assembly = assembly.trim();
        let short = found.assembly.split(',').next()?;
        if !found.name.eq_ignore_ascii_case(full.trim_end())
            || !(short.eq_ignore_ascii_case(assembly)
                || found.assembly.eq_ignore_ascii_case(assembly)
                || short == "System.Private.CoreLib" && assembly.eq_ignore_ascii_case("mscorlib"))
        {
            return None;
        }
        found
    } else {
        catalog::find(name)?
    };
    Some(ty(found.name))
}
pub(super) fn static_value(name: &str, key: &str) -> Option<Value> {
    if name.eq_ignore_ascii_case("Type") || name.eq_ignore_ascii_case("System.Type") {
        let filter = ["FilterName", "FilterNameIgnoreCase", "FilterAttribute"]
            .into_iter()
            .find(|f| f.eq_ignore_ascii_case(key))?;
        let class = "System.Reflection.MemberFilter";
        return Some(metadata(class, class, Some(filter), None, 0));
    }
    let t = catalog::find(name)?;
    let mut value = 0;
    let mut names = Vec::new();
    for piece in key.split(',') {
        let &(variant, v) = t
            .variants
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(piece.trim()))?;
        names.push(variant);
        value |= v;
    }
    Some(metadata(t.name, &names.join(", "), None, None, value))
}

fn reflected_member(info: &Metadata) -> Option<&'static catalog::Member> {
    let owner = info.owner.as_deref()?;
    member_table(owner)?.members().find(|m| {
        m.token == info.token
            && info.name.as_deref() == Some(m.name)
            && m.class == info.type_name.as_ref()
    })
}

fn member_value(owner: &str, m: &catalog::Member) -> Value {
    if m.kind == 128 {
        ty(m.result)
    } else {
        metadata(m.class, m.text, Some(m.name), Some(owner), m.token)
    }
}
fn enum_variant(name: &str, value: i32) -> Value {
    let Some(t) = catalog::lookup(name) else {
        return Value::Int32(value);
    };
    let label = t
        .variants
        .iter()
        .find(|(_, n)| *n == value)
        .map_or_else(|| value.to_string(), |(n, _)| n.to_string());
    types::static_value(name, &label, Span::default())
        .unwrap_or_else(|_| metadata(name, &label, None, None, value))
}
fn number(v: &Value) -> Option<i32> {
    match v {
        Value::Metadata(m) => Some(m.token),
        Value::Enum(_, n) => Some(*n),
        Value::TypeCode(n) => Some(i32::from(*n)),
        _ => data::integer(v).and_then(|n| i32::try_from(n).ok()),
    }
}
fn names(frame: &Frame<'_>, v: &Value) -> Option<Vec<String>> {
    match v {
        Value::Object(h) => match frame.inspect(*h).ok()? {
            Object::Array(a) => a.iter().map(type_arg).collect(),
            _ => None,
        },
        _ => Some(vec![type_arg(v)?]),
    }
}
fn type_arg(value: &Value) -> Option<String> {
    match value {
        Value::Type(s) => Some(encode(s).into_owned()),
        Value::String(s) => type_arg(&types::literal(s, Span::default()).ok()?),
        _ => None,
    }
}
fn arguments(frame: &Frame<'_>, v: &Value) -> Vec<Value> {
    if let Value::Object(h) = v
        && let Ok(Object::Array(a)) = frame.inspect(*h)
    {
        a.to_vec()
    } else if *v == Value::Null {
        Vec::new()
    } else {
        vec![v.clone()]
    }
}

struct Call<'a> {
    name: &'a str,
    method: &'a str,
    args: &'a [Value],
    span: Span,
    exception: &'a dyn Fn(&'static str, String) -> Error,
}
impl Call<'_> {
    fn missing(&self) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: invoke::count_error(self.method, self.args.len()),
        }
    }
    fn error(&self, id: &'static str, text: impl Into<String>) -> Error {
        (self.exception)(id, text.into())
    }
    fn conversion(&self, frame: &Frame<'_>, v: &Value, param: &str, target: &str) -> Error {
        let text = diagnostic_text(frame, v, self.span);
        let source = type_name(frame, v, self.span).unwrap_or_default();
        Error::Invocation {
            span: self.span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{param}", with value: "{text}", for "{}" to type "{target}": "Cannot convert the "{text}" value of type "{source}" to type "{target}".""#,
                self.method
            ),
        }
    }
    fn null(&self, param: &str) -> Error {
        self.error(
            "ArgumentNullException",
            format!("Value cannot be null. (Parameter '{param}')"),
        )
    }
    fn invalid(&self, flag: &str) -> Error {
        self.error(
            "InvalidOperationException",
            format!("Method may only be called on a Type for which Type.{flag} is true."),
        )
    }
    fn enumeration(&self, frame: &mut Frame<'_>) -> Result<Value, Error> {
        let name = self.name;
        let method = self.method;
        let v = self.args.first();
        if method == "GetEnumName"
            && !matches!(
                v,
                Some(
                    Value::Byte(_)
                        | Value::SByte(_)
                        | Value::Int16(_)
                        | Value::UInt16(_)
                        | Value::Int32(_)
                        | Value::UInt32(_)
                        | Value::Int64(_)
                        | Value::UInt64(_)
                        | Value::Metadata(_)
                        | Value::TypeCode(_)
                        | Value::Enum(..)
                        | Value::MemberType(_)
                )
            )
        {
            if v == Some(&Value::Null) {
                return Err(self.null("value"));
            }
            return Err(self.error("ArgumentException","The value passed in must be an enum base or an underlying type for an enum, such as an Int32. (Parameter 'value')"));
        }
        let Some(t) = catalog::lookup(name).filter(|t| t.underlying.is_some()) else {
            return Err(self.error(
                "ArgumentException",
                "Type provided must be an Enum. (Parameter 'enumType')",
            ));
        };
        let values = &t.variants;
        let result = match method {
            "GetEnumUnderlyingType" => ty(t.underlying.unwrap()),
            "GetEnumNames" => {
                let names = values.iter().map(|(name, _)| string(*name)).collect();
                array(frame, "String", names, self.span)?
            }
            "GetEnumValuesAsUnderlyingType" => {
                let underlying = values.iter().map(|(_, n)| Value::Int32(*n)).collect();
                array(frame, "Int32", underlying, self.span)?
            }
            "GetEnumValues" => {
                let variants = values.iter().map(|(_, n)| enum_variant(name, *n)).collect();
                array(
                    frame,
                    name.strip_prefix("System.").unwrap_or(name),
                    variants,
                    self.span,
                )?
            }
            "GetEnumName" => {
                let code = v.and_then(number);
                values
                    .iter()
                    .find(|(_, n)| Some(*n) == code)
                    .map_or(Value::Null, |(name, _)| string(*name))
            }
            "IsEnumDefined" => {
                let defined=match v{
                    Some(Value::String(s))=>values.iter().any(|(name,_)|*name==s.as_ref()),
                    Some(Value::Null)=>return Err(self.null("value")),
                    Some(v) if matches!(v,Value::Int32(_)) || type_name(frame,v,self.span).is_ok_and(|n|n==name)=>{
                        let code=number(v);
                        values.iter().any(|(_,n)|Some(*n)==code)
                    }
                    _=>return Err(self.error("ArgumentException",
                        "Enum underlying type and the object must be same type or object must be a String.")),
                };
                Value::Boolean(defined)
            }
            _ => return Err(self.missing()),
        };
        Ok(result)
    }
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    receiver: &Value,
    method: &str,
    args: &[Value],
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
    params: &[Param],
) -> Result<Output, Error> {
    let Value::Type(raw) = receiver else {
        return Err(Error::Unsupported(span));
    };
    let encoded = encode(raw);
    let name = encoded.as_ref();
    let t = catalog::lookup(name);
    let call = Call {
        name,
        method,
        args,
        span,
        exception,
    };
    let arg = || args.first().and_then(type_arg);
    if let Some(Param::Type | Param::TypeInfo) = params.first()
        && args.first().is_some_and(|v| *v != Value::Null)
        && arg().is_none()
    {
        return Err(call.conversion(frame, &args[0], "type", "System.Type"));
    }
    let boolean = |frame: &mut Frame<'_>, index: usize| {
        args.get(index).is_some_and(|v| {
            matches!(
                data::convert(frame, "Boolean", v.clone(), span),
                Ok(Value::Boolean(true))
            )
        })
    };
    let value = match (method, args) {
        ("AsType" | "GetTypeInfo" | "Clone", []) => receiver.clone(),
        ("GetElementType", []) => element(name).map_or(Value::Null, ty),
        ("GetArrayRank", []) => Value::Int32(
            rank(name).ok_or_else(|| call.error("ArgumentException", "Must be an array type."))?
                as i32,
        ),
        ("MakeArrayType" | "MakePointerType" | "MakeByRefType", _) => {
            if name.ends_with('&') {
                return Err(call.error(
                    "TypeLoadException",
                    format!(
                        "Could not load type '{name}' from assembly '{}'.",
                        assembly(name)
                    ),
                ));
            }
            let suffix = match method {
                "MakeByRefType" => "&".into(),
                "MakePointerType" => "*".into(),
                _ if args.is_empty() => "[]".into(),
                _ => match number(&args[0]).ok_or_else(|| call.missing())? {
                    1 => "[*]".into(),
                    n @ 2..=32 => format!("[{}]", ",".repeat(n as usize - 1)),
                    n if n > 32 => {
                        return Err(call.error(
                            "TypeLoadException",
                            format!(
                                "'{name}' from assembly '{}' has too many dimensions.",
                                assembly(name)
                            ),
                        ));
                    }
                    _ => {
                        return Err(call.error(
                            "IndexOutOfRangeException",
                            "Index was outside the bounds of the array.",
                        ));
                    }
                },
            };
            ty(&format!("{name}{suffix}"))
        }
        ("MakeFunctionPointerType", [params, ..]) => {
            let types = names(frame, params).ok_or_else(|| call.null("parameterTypes"))?;
            let prefix = if boolean(frame, 1) { "unmanaged " } else { "" };
            ty(&format!("{prefix}{name}({})", types.join(", ")))
        }
        (m, []) if m.starts_with("GetFunctionPointer") => {
            let Some((result, params)) = name.strip_suffix(')').and_then(|s| s.split_once('('))
            else {
                return Err(call.invalid("IsFunctionPointer"));
            };
            match m {
                "GetFunctionPointerReturnType" => ty(result.trim_start_matches("unmanaged ")),
                "GetFunctionPointerParameterTypes" => array(
                    frame,
                    "Type",
                    params
                        .split(", ")
                        .filter(|s| !s.is_empty())
                        .map(ty)
                        .collect(),
                    span,
                )?,
                _ => types_array(frame, "", span)?,
            }
        }
        ("GetInterfaces", []) => types_array(frame, &interfaces(name), span)?,
        ("GetInterface", [Value::String(request), ..]) => {
            let ignore = boolean(frame, 1);
            let list = interfaces(name);
            let mut candidates = parts(&list).filter(|s| {
                let actual = if request.contains('.') {
                    generic(s)
                } else {
                    simple(s)
                };
                if ignore {
                    actual.eq_ignore_ascii_case(request)
                } else {
                    actual == request.as_ref()
                }
            });
            let first = candidates.next();
            if candidates.next().is_some() {
                return Err(call.error(
                    "AmbiguousMatchException",
                    format!("Ambiguous match found for '{name}'."),
                ));
            }
            first.map_or(Value::Null, ty)
        }
        ("GetInterfaceMap", [_]) => {
            let target = arg().ok_or_else(|| call.null("interfaceType"))?;
            if !const_flag(&target, "ISINTERFACE").unwrap_or(false) {
                return Err(call.error("ArgumentException", "Type passed must be an interface."));
            }
            if !parts(&interfaces(name)).any(|s| s == target) {
                return Err(call.error("ArgumentException", "Interface not found."));
            }
            metadata(
                "System.Reflection.InterfaceMapping",
                "System.Reflection.InterfaceMapping",
                Some(&target),
                Some(name),
                0,
            )
        }
        ("FindInterfaces", [Value::Null, _]) => return Err(call.null("filter")),
        ("FindInterfaces", [v, _]) => {
            return Err(call.conversion(frame, v, "filter", "System.Reflection.TypeFilter"));
        }
        ("GetOptionalCustomModifiers" | "GetRequiredCustomModifiers", []) => {
            types_array(frame, "", span)?
        }
        ("GetGenericArguments", []) => array(frame, "Type", generic_arguments(name), span)?,
        ("GetGenericTypeDefinition", []) if generic(name) != name && element(name).is_none() => {
            ty(generic(name))
        }
        ("GetGenericTypeDefinition", []) => {
            let Some(def) = t.map(|t| t.definition).filter(|s| !s.is_empty()) else {
                return Err(call.error(
                    "InvalidOperationException",
                    "This operation is only valid on generic types.",
                ));
            };
            ty(def)
        }
        ("GetNullableUnderlyingType", [])
            if generic(name) == "System.Nullable`1" && element(name).is_none() =>
        {
            generics::type_arguments(name)
                .first()
                .map_or(Value::Null, |s| ty(s))
        }
        ("GetNullableUnderlyingType", []) => Value::Null,
        ("MakeGenericType", _) => generics::invoke(frame, &call, t)?,
        ("GetGenericParameterConstraints", []) if let Some(p) = parameter(name) => {
            types_array(frame, p.parameter.constraints, span)?
        }
        (
            "get_DeclaringMethod"
            | "get_GenericParameterAttributes"
            | "get_GenericParameterPosition",
            [],
        ) if parameter(name).is_some() => {
            property(frame, receiver, &method[4..].to_ascii_uppercase(), span)?
                .unwrap_or(Value::Null)
        }
        (
            "GetGenericParameterConstraints"
            | "get_DeclaringMethod"
            | "get_GenericParameterAttributes"
            | "get_GenericParameterPosition",
            [],
        ) => return Err(call.invalid("IsGenericParameter")),
        ("IsSubclassOf", [_]) => {
            Value::Boolean(subtype(name, &arg().ok_or_else(|| call.null("c"))?))
        }
        ("IsAssignableFrom", [_]) => Value::Boolean(arg().is_some_and(|s| assignable(&s, name))),
        ("IsAssignableTo", [_]) => Value::Boolean(arg().is_some_and(|s| assignable(name, &s))),
        ("IsInstanceOfType", [v]) => {
            Value::Boolean(type_name(frame, v, span).is_ok_and(|s| assignable(&encode(&s), name)))
        }
        ("IsEquivalentTo", [_]) => Value::Boolean(arg().as_deref() == Some(name)),
        ("HasSameMetadataDefinitionAs", [Value::Null]) => return Err(call.null("other")),
        ("HasSameMetadataDefinitionAs", [_]) => Value::Boolean(arg().is_some_and(|s| {
            generic(&s) == generic(name)
                || (element(name).is_some()
                    && element(&s).is_some()
                    && assembly(name) == assembly(&s))
        })),
        ("GetMemberWithSameMetadataDefinitionAs", [v]) => {
            if *v == Value::Null {
                return Err(call.null("member"));
            }
            if let Value::Metadata(m) = v
                && m.token == search::ARRAY_TOKEN
                && let (Some(source), Some(method)) = (m.owner.as_deref(), m.name.as_deref())
                && module(source) == module(name)
                && let Some(found) = search::array_member(name, method)
            {
                found
            } else if let Value::Metadata(m) = v
                && let Some(source) = reflected_member(m)
                && let Some(found) = member_table(name).and_then(|t| {
                    t.members().find(|candidate| {
                        candidate.token == source.token
                            && module(candidate.declaring) == module(source.declaring)
                    })
                })
            {
                member_value(name, found)
            } else {
                return Err(call.error(
                    "ArgumentException",
                    format!(
                        "A MemberInfo that matches '{}' could not be found. (Parameter 'member')",
                        arg().map_or_else(
                            || match v {
                                Value::Metadata(info) =>
                                    info.name.as_deref().unwrap_or(&info.text).to_owned(),
                                _ => data::scalar_string(v).unwrap_or_default(),
                            },
                            |s| simple_name(&s)
                        )
                    ),
                ));
            }
        }
        ("GetCustomAttributesData", []) => attribute_values(frame, name, None, false, true, span)?,
        ("GetCustomAttributes" | "IsDefined", _) => {
            let filter = if args.len() == 2 {
                Some(arg().ok_or_else(|| call.null("attributeType"))?)
            } else {
                None
            };
            let result = attribute_values(
                frame,
                name,
                filter.as_deref(),
                args.last() == Some(&Value::Boolean(true)),
                false,
                span,
            )?;
            if method == "IsDefined" {
                Value::Boolean(!arguments(frame, &result).is_empty())
            } else {
                result
            }
        }
        ("IsEnumDefined", _) => call.enumeration(frame)?,
        (m, _) if m.starts_with("GetEnum") => call.enumeration(frame)?,
        (getter, []) if getter.starts_with("get_") => {
            property(frame, receiver, &getter[4..].to_ascii_uppercase(), span)?
                .ok_or_else(|| call.missing())?
        }
        ("InvokeMember", _) => return invoke_member::invoke_member(frame, &call),
        _ => return search::find(frame, &call, params).map(Some),
    };
    Ok(Some(value))
}
