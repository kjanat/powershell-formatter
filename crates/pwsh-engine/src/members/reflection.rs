//! Native System.Type reflection over a closed set of generated CLR metadata.
//! Resolved members describe their defining type and metadata token. No
//! reflective operation loads an assembly or calls into a host runtime.
use super::binding::Param;
use super::*;
use crate::data;
use crate::data::Argument as _;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::Metadata;
use pwsh_runtime::MetadataSequence;
use pwsh_runtime::Output;
use pwsh_runtime::TypeRef;
use pwsh_runtime::TypeSignature;
use std::borrow::Cow;
use std::rc::Rc;
mod catalog;
mod generics;
use catalog::Type;
pub(super) use generics::generic_display;
pub(super) use generics::type_assignable;
#[cfg(test)]
pub(super) mod coverage;
mod invoke_member;
mod search;
mod shape;
mod substitution;
pub(super) use shape::assembly;
pub(super) use shape::assignable;
pub(super) use shape::parameter_name;
use shape::*;
use substitution::Substitution;
use substitution::declared_on;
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
    crate::limits::array::<Value>(frame, values.len(), span)?;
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
fn type_ref(name: &str) -> Option<TypeRef> {
    if name.is_empty() {
        return None;
    }
    Some(generics::shared(name).unwrap_or_else(|| TypeRef::Named(expand_type(name).into())))
}
fn ty(name: &str) -> Value {
    type_ref(name).map_or(Value::Null, Value::from)
}

fn interface_array(
    frame: &mut Frame<'_>,
    receiver: &Value,
    name: &str,
    span: Span,
) -> Result<Value, Error> {
    let items = parts(&interfaces(name))
        .map(|i| generics::inherited_type(receiver, i))
        .collect();
    array(frame, "Type", items, span)
}
fn metadata(class: &str, text: &str, name: Option<&str>, owner: Option<&str>, token: i32) -> Value {
    Value::Metadata(Rc::new(Metadata {
        type_name: class.into(),
        text: text.into(),
        name: name.map(Into::into),
        owner: owner.map(Into::into),
        closed_owner: None,
        token,
    }))
}
fn array(
    frame: &mut Frame<'_>,
    element: &str,
    items: Vec<Value>,
    span: Span,
) -> Result<Value, Error> {
    crate::limits::typed_array(frame, element, 1, items.len(), span)?;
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
    pwsh_runtime::enums::EnumKind::resolve(t.name)?
        .parse(key)
        .map(Value::Enum)
}

fn reflected_member(info: &Metadata) -> Option<&'static catalog::Member> {
    let owner = info.owner.as_deref()?;
    member_table(owner)?
        .by_token(info.token)
        .find(|m| info.name.as_deref() == Some(m.name) && m.class == info.type_name.as_ref())
}

// A display name can omit the calling convention of a function pointer.
// Retain the actual owner alongside the catalogue key on each MemberInfo.
fn closed_owner(receiver: &Value) -> Option<&TypeSignature> {
    match receiver {
        Value::TypeSignature(sig) => Some(sig),
        _ => None,
    }
}

pub(crate) fn metadata_text(frame: &Frame<'_>, m: &Metadata, span: Span) -> Result<String, Error> {
    let Some(sig) = &m.closed_owner else {
        return Ok(m.text.to_string());
    };
    if m.token == search::ARRAY_TOKEN
        && let Some((before, after)) = m.text.split_once("{element}")
        && let Some(inner) = element(sig.suffix())
    {
        let ty = sig.with_suffix(inner);
        let units = ty.units().saturating_add(before.len() + after.len());
        crate::limits::materialized_string(frame, units, span)?;
        return Ok(format!("{before}{ty}{after}"));
    }
    // A wrapper inherits its own members. The element's type arguments
    // do not bind generic parameters declared by System.Array.
    if !sig.suffix().is_empty() {
        return Ok(m.text.to_string());
    }
    let Some(method) = reflected_member(m) else {
        return Ok(m.text.to_string());
    };
    let Some(def) = sig.definition().and_then(catalog::lookup) else {
        return Ok(m.text.to_string());
    };
    let mut result = String::new();
    let mut units = 0usize;
    substitution::signature_parts(method, |part, depth| {
        let arg = depth
            .and_then(|_| def.parameters.iter().position(|p| p.name == part))
            .and_then(|i| sig.parameter(i));
        if let Some(TypeRef::Signature(child)) = arg {
            units = units.saturating_add(child.units());
            crate::limits::materialized_string(frame, units, span)?;
            use std::fmt::Write as _;
            write!(&mut result, "{child}").unwrap();
        } else {
            let part = match arg {
                Some(TypeRef::Named(t))
                    if depth == Some(0) && const_flag(t, Property::IsPrimitive) == Some(true) =>
                {
                    Cow::Borrowed(simple(t))
                }
                Some(TypeRef::Named(t)) => Cow::Owned(display_type(t)),
                _ => Cow::Borrowed(part),
            };
            units = units.saturating_add(part.encode_utf16().count());
            result.push_str(&part);
        }
        Ok(())
    })?;
    crate::limits::materialized_string(frame, units, span)?;
    Ok(result)
}

fn member_value(owner: &str, m: &catalog::Member) -> Value {
    bound_member_value(owner, None, m)
}

fn bound_member_value(owner: &str, closed: Option<&TypeSignature>, m: &catalog::Member) -> Value {
    if m.kind == 128 {
        ty(m.result)
    } else if let Some(sig) = closed {
        Value::Metadata(Rc::new(Metadata {
            type_name: m.class.into(),
            text: m.text.into(),
            name: Some(m.name.into()),
            owner: Some(owner.into()),
            closed_owner: Some(sig.clone()),
            token: m.token,
        }))
    } else {
        metadata(
            m.class,
            &Substitution::new(owner).signature(m),
            Some(m.name),
            Some(owner),
            m.token,
        )
    }
}
fn number(v: &Value) -> Option<i32> {
    match v {
        Value::Enum(n) => Some(n.bits()),
        _ => v.integer_as::<i32>(),
    }
}
// Resolve names with the same metadata used for PowerShell reflection.
// Keep parameter identity intact even when two parameters display as T.
fn signature_child(ty: TypeRef) -> TypeRef {
    match ty {
        TypeRef::Named(name) if !name.open() && contains_parameters(&name) => {
            let display = display_type(&name);
            TypeRef::Named(name.with_parameters(display.into()))
        }
        other => other,
    }
}

pub(super) fn type_operand(v: &Value, span: Span) -> Option<TypeRef> {
    match v {
        Value::String(s) => types::literal(s, span).ok()?.try_into().ok(),
        _ => v.try_into().ok(),
    }
}
fn type_operands(frame: &Frame<'_>, v: &Value, span: Span) -> Option<Vec<TypeRef>> {
    match v {
        Value::Object(h) => match frame.inspect(*h).ok()? {
            Object::Array(a) => a.iter().map(|value| type_operand(value, span)).collect(),
            _ => None,
        },
        _ => Some(vec![type_operand(v, span)?]),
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

// A constructed type shares its definition's metadata token. Arrays,
// pointers and byrefs all have the nil TypeDef token within their module.
#[derive(PartialEq, Eq)]
enum Definition<'a> {
    Named(&'a str),
    Compound(&'static str),
}

fn metadata_definition(ty: &TypeRef) -> Definition<'_> {
    match ty {
        TypeRef::Named(name) if element(name).is_none() => Definition::Named(generic(name)),
        TypeRef::Signature(sig)
            if sig.suffix().is_empty()
                && let Some(name) = sig.definition() =>
        {
            Definition::Named(name)
        }
        _ => Definition::Compound(module(ty.defining_name())),
    }
}

struct Call<'a> {
    name: &'a str,
    method: Op,
    args: &'a [Value],
    span: Span,
    exception: &'a dyn Fn(&'static str, String) -> Error,
}
impl Call<'_> {
    fn function_pointer(
        &self,
        frame: &Frame<'_>,
        receiver: &Value,
        params: &Value,
        unmanaged: bool,
    ) -> Result<Value, Error> {
        const PARAM: &str = "parameterTypes";
        let result = TypeRef::try_from(receiver).map_err(|_| self.missing())?;
        // A scalar enum or Char binds as the length of a new Type[].
        // Every element in that array would be null, so avoid allocating it.
        let length = match params {
            Value::Enum(_) | Value::Char(_) => number(params),
            Value::Metadata(m)
                if catalog::lookup(&m.type_name).is_some_and(|t| t.underlying.is_some()) =>
            {
                Some(m.token)
            }
            _ => None,
        };
        let array = if let Value::Object(h) = params
            && let Ok(Object::Array(a)) = frame.inspect(*h)
        {
            Some(&a[..])
        } else {
            None
        };
        let values = match (length, params) {
            (Some(_), _) | (_, Value::Null | Value::AutomationNull) => &[][..],
            _ => array.unwrap_or_else(|| std::slice::from_ref(params)),
        };
        crate::limits::materialized_items::<TypeRef>(frame, values.len(), self.span)?;
        let mut parameters = Vec::with_capacity(values.len());
        let mut invalid = length.filter(|&n| n != 0).map(|_| self.null(PARAM));
        // PowerShell converts the complete Type[] before CLR validation.
        // Remember the first validation failure while checking conversions.
        for value in values {
            if matches!(value, Value::Null | Value::AutomationNull) {
                invalid.get_or_insert_with(|| self.null(PARAM));
                continue;
            }
            let converted = types::convert_type(frame, value.clone(), self.span)
                .map_err(|err| self.parameter_conversion(frame, params, array.is_some(), err))?;
            let ty = TypeRef::try_from(converted).map_err(|_| self.null(PARAM))?;
            if let TypeRef::Named(name) = &ty
                && (name.as_ref() == "System.Void"
                    || const_flag(name, Property::IsGenericTypeDefinition) == Some(true))
            {
                invalid.get_or_insert_with(|| {
                    let display = display_type(name);
                    self.error(
                        "ArgumentException",
                        format!(
                            "'{display}' cannot be used as a parameter type for a function pointer. (Parameter '{PARAM}')"
                        ),
                    )
                });
            }
            parameters.push(signature_child(ty));
        }
        if let TypeRef::Named(name) = &result
            && const_flag(name, Property::IsGenericTypeDefinition) == Some(true)
        {
            return Err(self.error(
                "InvalidOperationException",
                format!(
                    "'{}' cannot be used as the return type of a function pointer.",
                    display_type(name)
                ),
            ));
        }
        if let Some(err) = invalid {
            return Err(err);
        }
        Ok(Value::TypeSignature(
            pwsh_runtime::TypeSignature::function_pointer(
                signature_child(result),
                parameters,
                unmanaged,
            ),
        ))
    }

    fn parameter_conversion(
        &self,
        frame: &Frame<'_>,
        params: &Value,
        array: bool,
        err: Error,
    ) -> Error {
        let Error::Invocation { message, .. } = err else {
            return err;
        };
        let text = diagnostic_text(frame, params, self.span);
        let generic = self.method == Op::MakeGenericType;
        let param = if generic {
            "typeArguments"
        } else {
            "parameterTypes"
        };
        let convertible = matches!(params, Value::Boolean(_) | Value::DateTime(_));
        let scalar = generic && !array && (self.args.len() > 1 || !convertible);
        let target = if scalar {
            "System.Type"
        } else {
            "System.Type[]"
        };
        let detail = if array || scalar {
            message
        } else if convertible {
            let source = type_name(frame, params, self.span).unwrap_or_default();
            format!(
                r#"Cannot convert value "{text}" to type "{target}". Error: "Invalid cast from '{source}' to '{target}'.""#
            )
        } else {
            format!(r#"Cannot convert value "{text}" to type "{target}". Error: "{message}""#)
        };
        Error::Invocation {
            span: self.span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{param}", with value: "{text}", for "{}" to type "{target}": "{detail}""#,
                self.method
            ),
        }
    }

    fn missing(&self) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: invoke::count_error(self.method.name(), self.args.len()),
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
        if method == Op::GetEnumName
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
                        | Value::Enum(..)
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
        let values = t.variants;
        let result = match method {
            Op::GetEnumUnderlyingType => ty(t.underlying.unwrap()),
            Op::GetEnumNames => {
                let names = values.iter().map(|(name, _)| string(*name)).collect();
                array(frame, "String", names, self.span)?
            }
            Op::GetEnumValuesAsUnderlyingType => {
                let underlying = values.iter().map(|(_, n)| Value::Int32(*n)).collect();
                array(frame, "Int32", underlying, self.span)?
            }
            Op::GetEnumValues => {
                let kind =
                    pwsh_runtime::enums::EnumKind::resolve(name).ok_or_else(|| self.missing())?;
                let variants = values
                    .iter()
                    .map(|(_, n)| kind.from_bits(*n).map(Value::Enum))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| self.missing())?;
                array(
                    frame,
                    name.strip_prefix("System.").unwrap_or(name),
                    variants,
                    self.span,
                )?
            }
            Op::GetEnumName => {
                let code = v.and_then(number);
                values
                    .iter()
                    .find(|(_, n)| Some(*n) == code)
                    .map_or(Value::Null, |(name, _)| string(*name))
            }
            Op::IsEnumDefined => {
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
    method: Op,
    args: &[Value],
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
    params: &[Param],
) -> Result<Output, Error> {
    // A function pointer has no CLR FullName. Only its outer shape is
    // relevant to the array, by-ref and pointer operations below.
    let encoded = match receiver {
        Value::Type(raw) => encode(raw),
        Value::TypeSignature(p) => match p.definition() {
            Some(def) => Cow::Owned(format!("{def}{}", p.suffix())),
            None => Cow::Borrowed(p.suffix()),
        },
        _ => return Err(Error::Unsupported(span)),
    };
    let name = encoded.as_ref();
    let t = catalog::lookup(name);
    // Bind type-valued string arguments once, retaining a constructed
    // signature for interface, assignability and metadata comparisons.
    let converted;
    let args = if let ([v @ Value::String(_)], Some(Param::Type | Param::TypeInfo)) =
        (args, params.first())
        && let Some(ty) = type_operand(v, span)
    {
        converted = [Value::from(ty)];
        &converted[..]
    } else {
        args
    };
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
        && !matches!(args.first(), Some(Value::TypeSignature(_)))
        && arg().is_none()
    {
        return Err(call.conversion(frame, &args[0], "type", "System.Type"));
    }
    let boolean = |frame: &mut Frame<'_>, index: usize| {
        args.get(index)
            .is_some_and(|v| v.boolean(frame, span).unwrap_or(false))
    };
    let value = match (method, args) {
        (Op::AsType | Op::GetTypeInfo | Op::Clone, []) => receiver.clone(),
        (Op::GetElementType, []) => element(name).map_or(Value::Null, |base| match receiver {
            Value::TypeSignature(p) => {
                Value::TypeSignature(p.with_suffix(&base[p.definition().map_or(0, str::len)..]))
            }
            _ => ty(base),
        }),
        (Op::GetArrayRank, []) => Value::Int32(
            rank(name).ok_or_else(|| call.error("ArgumentException", "Must be an array type."))?
                as i32,
        ),
        (Op::MakeArrayType | Op::MakePointerType | Op::MakeByRefType, _) => {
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
                Op::MakeByRefType => "&".into(),
                Op::MakePointerType => "*".into(),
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
            let wrapped = format!("{name}{suffix}");
            match receiver {
                Value::TypeSignature(p) => Value::TypeSignature(
                    p.with_suffix(&wrapped[p.definition().map_or(0, str::len)..]),
                ),
                _ => ty(&wrapped),
            }
        }
        (Op::MakeFunctionPointerType, [params, ..]) => {
            let unmanaged = boolean(frame, 1);
            call.function_pointer(frame, receiver, params, unmanaged)?
        }
        (
            m @ (Op::GetFunctionPointerParameterTypes
            | Op::GetFunctionPointerReturnType
            | Op::GetFunctionPointerCallingConventions),
            [],
        ) => {
            let Value::TypeSignature(pointer) = receiver else {
                return Err(call.invalid("IsFunctionPointer"));
            };
            if pointer.definition().is_some() || !pointer.suffix().is_empty() {
                return Err(call.invalid("IsFunctionPointer"));
            }
            match m {
                Op::GetFunctionPointerReturnType => pointer
                    .return_type()
                    .ok_or_else(|| call.invalid("IsFunctionPointer"))?
                    .clone()
                    .into(),
                Op::GetFunctionPointerParameterTypes => {
                    let types = pointer.parameters();
                    crate::limits::typed_array(frame, "Type", 1, types.len(), span)?;
                    array(
                        frame,
                        "Type",
                        types.cloned().map(Value::from).collect(),
                        span,
                    )?
                }
                _ => types_array(frame, "", span)?,
            }
        }
        (Op::GetInterfaces | Op::GetInterface | Op::ReadImplementedInterfaces, _)
            if let Value::TypeSignature(p) = receiver
                && p.definition().is_none()
                && p.suffix() == "[]" =>
        {
            let element = p.with_suffix("");
            crate::limits::materialized_string(frame, element.units(), span)?;
            return Err(call.error(
                "ArgumentException",
                format!("The type '{element}' may not be used as a type argument."),
            ));
        }
        (Op::GetInterfaces, []) => interface_array(frame, receiver, name, span)?,
        (Op::GetInterface, [Value::String(request), ..]) => {
            let ignore = boolean(frame, 1);
            let list = interfaces(name);
            let mut candidates = parts(&list).filter(|s| {
                let family = s.split_once('[').map_or(*s, |(family, _)| family);
                let actual = if request.contains('.') {
                    family
                } else {
                    simple(family)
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
            first.map_or(Value::Null, |i| generics::inherited_type(receiver, i))
        }
        (Op::GetInterfaceMap, [requested]) => {
            let target = match requested {
                Value::TypeSignature(s) => s
                    .definition()
                    .filter(|_| s.suffix().is_empty())
                    .unwrap_or_default()
                    .to_owned(),
                _ => arg().ok_or_else(|| call.null("interfaceType"))?,
            };
            if !const_flag(&target, Property::IsInterface).unwrap_or(false) {
                return Err(call.error("ArgumentException", "Type passed must be an interface."));
            }
            let requested = match requested {
                Value::TypeSignature(_) => requested.clone(),
                _ => ty(&target),
            };
            let candidates = interfaces(name);
            let template = parts(&candidates)
                .find(|candidate| generics::inherited_type(receiver, candidate) == requested)
                .ok_or_else(|| call.error("ArgumentException", "Interface not found."))?;
            Value::Metadata(Rc::new(Metadata {
                type_name: "System.Reflection.InterfaceMapping".into(),
                text: "System.Reflection.InterfaceMapping".into(),
                name: Some(template.into()),
                owner: Some(name.into()),
                closed_owner: match receiver {
                    Value::TypeSignature(s) => Some(s.clone()),
                    _ => None,
                },
                token: 0,
            }))
        }
        (Op::FindInterfaces, [Value::Null, _]) => return Err(call.null("filter")),
        (Op::FindInterfaces, [v, _]) => {
            return Err(call.conversion(frame, v, "filter", "System.Reflection.TypeFilter"));
        }
        (Op::GetOptionalCustomModifiers | Op::GetRequiredCustomModifiers, []) => {
            types_array(frame, "", span)?
        }
        (Op::GetGenericArguments, [])
            if let Value::TypeSignature(p) = receiver
                && p.definition().is_some()
                && p.suffix().is_empty() =>
        {
            crate::limits::typed_array(frame, "Type", 1, p.parameters().len(), span)?;
            array(
                frame,
                "Type",
                p.parameters().cloned().map(Value::from).collect(),
                span,
            )?
        }
        (Op::GetGenericArguments, []) => array(frame, "Type", generic_arguments(name), span)?,
        (Op::GetGenericTypeDefinition, []) if generic(name) != name && element(name).is_none() => {
            ty(generic(name))
        }
        (Op::GetGenericTypeDefinition, []) => {
            let Some(def) = t.map(|t| t.definition).filter(|s| !s.is_empty()) else {
                return Err(call.error(
                    "InvalidOperationException",
                    "This operation is only valid on generic types.",
                ));
            };
            ty(def)
        }
        (Op::GetNullableUnderlyingType, [])
            if generic(name) == "System.Nullable`1" && element(name).is_none() =>
        {
            match receiver {
                Value::TypeSignature(s) => s.parameter(0).cloned().map(Value::from),
                _ => generic_arguments(name).into_iter().next(),
            }
            .unwrap_or(Value::Null)
        }
        (Op::GetNullableUnderlyingType, []) => Value::Null,
        (Op::MakeGenericType, _) => generics::invoke(
            frame,
            &call,
            t.filter(|_| !matches!(receiver, Value::TypeSignature(_))),
        )?,
        (Op::GetGenericParameterConstraints, []) if let Some(p) = parameter(name) => {
            types_array(frame, p.parameter.constraints, span)?
        }
        (
            Op::ReadDeclaringMethod
            | Op::ReadGenericParameterAttributes
            | Op::ReadGenericParameterPosition,
            [],
        ) if parameter_name(name).is_some() => property(
            frame,
            receiver,
            Property::getter(method).ok_or_else(|| call.missing())?,
            span,
        )?
        .unwrap_or(Value::Null),
        (
            Op::GetGenericParameterConstraints
            | Op::ReadDeclaringMethod
            | Op::ReadGenericParameterAttributes
            | Op::ReadGenericParameterPosition,
            [],
        ) => return Err(call.invalid("IsGenericParameter")),
        (Op::IsEquivalentTo | Op::IsAssignableFrom | Op::IsAssignableTo, [other])
            if matches!(receiver, Value::TypeSignature(_))
                || matches!(other, Value::TypeSignature(_)) =>
        {
            let Ok(other) = TypeRef::try_from(other) else {
                return Ok(Some(Value::Boolean(false)));
            };
            let receiver = TypeRef::try_from(receiver).map_err(|_| call.missing())?;
            let matches = match method {
                Op::IsAssignableFrom => type_assignable(other, receiver),
                Op::IsAssignableTo => type_assignable(receiver, other),
                _ => receiver == other,
            };
            Value::Boolean(matches)
        }
        (Op::IsSubclassOf, [other @ Value::TypeSignature(_)]) => {
            let mut ty = receiver.clone();
            let mut parent = base(name);
            let mut found = false;
            while !parent.is_empty() {
                ty = generics::inherited_type(&ty, parent);
                if ty == *other {
                    found = true;
                    break;
                }
                parent = base(parent);
            }
            Value::Boolean(found)
        }
        (Op::IsSubclassOf, [_]) => {
            Value::Boolean(subtype(name, &arg().ok_or_else(|| call.null("c"))?))
        }
        (Op::IsAssignableFrom, [_]) => Value::Boolean(arg().is_some_and(|s| assignable(&s, name))),
        (Op::IsAssignableTo, [_]) => Value::Boolean(arg().is_some_and(|s| assignable(name, &s))),
        (Op::IsInstanceOfType, [Value::Null | Value::AutomationNull]) => Value::Boolean(false),
        (Op::IsInstanceOfType, [v]) => {
            let actual = runtime_type(frame, v, span)?;
            let target = TypeRef::try_from(receiver).map_err(|_| call.missing())?;
            Value::Boolean(type_assignable(actual, target))
        }
        (Op::IsEquivalentTo, [_]) => Value::Boolean(arg().as_deref() == Some(name)),
        (Op::HasSameMetadataDefinitionAs, [Value::Null]) => return Err(call.null("other")),
        (Op::HasSameMetadataDefinitionAs, [v]) => {
            let lhs = TypeRef::try_from(receiver).map_err(|_| call.missing())?;
            Value::Boolean(
                type_operand(v, span)
                    .is_some_and(|rhs| metadata_definition(&lhs) == metadata_definition(&rhs)),
            )
        }
        (Op::GetMemberWithSameMetadataDefinitionAs, [v]) => {
            if *v == Value::Null {
                return Err(call.null("member"));
            }
            if let Value::Metadata(m) = v
                && m.token == search::ARRAY_TOKEN
                && let (Some(source), Some(method)) = (m.owner.as_deref(), m.name.as_deref())
                && module(source) == module(name)
                && let Some(found) = search::array_member(name, closed_owner(receiver), method)
            {
                found
            } else if let Value::Metadata(m) = v
                && let Some(source) = reflected_member(m)
                && let Some(found) = member_table(name).and_then(|t| {
                    t.by_token(source.token)
                        .find(|candidate| module(candidate.declaring) == module(source.declaring))
                })
            {
                bound_member_value(name, closed_owner(receiver), found)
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
        (Op::GetCustomAttributesData, []) => {
            attribute_values(frame, name, None, false, true, span)?
        }
        (Op::GetCustomAttributes | Op::IsDefined, _) => {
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
            if method == Op::IsDefined {
                Value::Boolean(!arguments(frame, &result).is_empty())
            } else {
                result
            }
        }
        (Op::IsEnumDefined, _) => call.enumeration(frame)?,
        (
            Op::GetEnumName
            | Op::GetEnumNames
            | Op::GetEnumUnderlyingType
            | Op::GetEnumValues
            | Op::GetEnumValuesAsUnderlyingType,
            _,
        ) => call.enumeration(frame)?,
        (getter, []) if let Some(key) = Property::getter(getter) => {
            property(frame, receiver, key, span)?.ok_or_else(|| call.missing())?
        }
        (Op::InvokeMember, _) => return invoke_member::invoke_member(frame, &call),
        _ => return search::find(frame, &call, params, closed_owner(receiver)).map(Some),
    };
    Ok(Some(value))
}
