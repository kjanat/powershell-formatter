//! Type and reflected-member property access, shared with explicit getters.
use super::*;
use pwsh_runtime::enums::MemberTypes;

pub(super) fn attribute_values(
    frame: &mut Frame<'_>,
    name: &str,
    filter: Option<&str>,
    inherit: bool,
    details: bool,
    span: Span,
) -> Result<Value, Error> {
    let t = catalog::lookup(name);
    if details {
        let mut items: Vec<_> = t
            .into_iter()
            .flat_map(|t| t.annotations.iter())
            .map(|&(attr, text)| {
                metadata(
                    "System.Reflection.RuntimeCustomAttributeData",
                    text,
                    None,
                    Some(attr),
                    0,
                )
            })
            .collect();
        if rank(name).is_some() {
            items.push(metadata(
                "System.Reflection.RuntimeCustomAttributeData",
                "[System.SerializableAttribute()]",
                None,
                Some("System.SerializableAttribute"),
                0,
            ));
        }
        sequence(frame, MetadataSequence::CustomAttributes, items, span)
    } else {
        let attrs = t.map_or("", |t| t.instances[usize::from(inherit)]);
        let items = parts(attrs)
            .filter(|attr| filter.is_none_or(|f| f == "System.Attribute" || assignable(attr, f)))
            .map(|attr| metadata(attr, attr, None, None, 0))
            .collect();
        let element = filter
            .and_then(|name| name.strip_prefix("System."))
            .filter(|name| name.ends_with("Attribute") || *name == "String")
            .unwrap_or("Object");
        array(frame, element, items, span)
    }
}
pub(in crate::members) fn property(
    frame: &mut Frame<'_>,
    receiver: &Value,
    key: Property,
    span: Span,
) -> Result<Option<Value>, Error> {
    if let Value::Metadata(m) = receiver {
        // A RuntimeTypeHandle retains its owner for identity. It does
        // not expose MemberInfo or InterfaceMapping properties.
        if m.type_name.as_ref() == "System.RuntimeTypeHandle" {
            return Ok(None);
        }
        let owner = m.owner.as_deref().unwrap_or("");
        let t = catalog::lookup(owner);
        let member = reflected_member(m);
        if m.token == search::ARRAY_TOKEN
            && let Some(inner) = element(owner)
        {
            let constructor = m.name.as_deref() == Some(".ctor");
            let element_type = |address: bool| {
                if let Some(sig) = &m.closed_owner {
                    let base = sig.element_type()?;
                    return Some(Value::TypeSignature(if address {
                        base.with_modifier(TypeModifier::ByRef)?
                    } else {
                        base
                    }));
                }
                Some(if address {
                    ty(&format!("{inner}&"))
                } else {
                    ty(inner)
                })
            };
            let value = match key {
                Property::DeclaringType => Some(
                    m.closed_owner
                        .clone()
                        .map_or_else(|| ty(owner), Value::TypeSignature),
                ),
                Property::ReturnType => Some(match m.name.as_deref() {
                    Some("Get") => element_type(false).unwrap_or(Value::Null),
                    Some("Set") => ty("System.Void"),
                    Some("Address") => element_type(true).unwrap_or(Value::Null),
                    _ => Value::Null,
                }),
                Property::IsConstructor => Some(Value::Boolean(constructor)),
                Property::IsPublic => Some(Value::Boolean(true)),
                Property::MemberType => Some(Value::from(if constructor {
                    MemberTypes::CONSTRUCTOR
                } else {
                    MemberTypes::METHOD
                })),
                _ => None,
            };
            if value.is_some() {
                return Ok(value);
            }
        }
        return Ok(Some(match key {
            Property::Name => m.name.clone().map_or(Value::Null, string),
            Property::FullName => string(metadata_text(frame, m, span)?),
            Property::ReflectedType if let Some(sig) = &m.closed_owner => {
                Value::TypeSignature(sig.clone())
            }
            Property::DeclaringType
                if let Some(sig) = &m.closed_owner
                    && member.is_some_and(|x| declared_on(x, owner)) =>
            {
                Value::TypeSignature(sig.clone())
            }
            Property::MetadataToken | Property::EnumValue => Value::Int32(m.token),
            Property::TargetType if let Some(sig) = &m.closed_owner => {
                Value::TypeSignature(sig.clone())
            }
            Property::InterfaceType if let Some(sig) = &m.closed_owner => generics::inherited_type(
                &Value::TypeSignature(sig.clone()),
                m.name.as_deref().unwrap_or(""),
            ),
            Property::AttributeType | Property::ReflectedType | Property::TargetType => ty(owner),
            Property::InterfaceType => ty(m.name.as_deref().unwrap_or("")),
            Property::DeclaringType => ty(member.map_or("", |m| {
                if declared_on(m, owner) {
                    owner
                } else {
                    m.declaring
                }
            })),
            Property::FieldType
            | Property::ReflectedPropertyType
            | Property::ReturnType
            | Property::EventHandlerType => member
                .and_then(|method| {
                    Substitution::new(owner).result_type(method, m.closed_owner.as_ref())
                })
                .map_or(Value::Null, Value::from),
            Property::MemberType => Value::from(
                MemberTypes::try_from(member.map_or(0, |m| m.kind))
                    .map_err(|_| Error::Unsupported(span))?,
            ),
            Property::IsStatic => Value::Boolean(member.is_some_and(|m| m.mask & 8 != 0)),
            Property::IsPublic => Value::Boolean(member.is_some_and(|m| m.mask & 16 != 0)),
            Property::IsGenericMethod | Property::IsGenericMethodDefinition => {
                Value::Boolean(member.is_some_and(|m| m.generic > 0))
            }
            Property::IsConstructor => Value::Boolean(member.is_some_and(|m| m.kind == 1)),
            Property::Pack | Property::Size | Property::CharSet | Property::Value
                if m.type_name.ends_with(".StructLayoutAttribute") =>
            {
                let Some(t) = t else { return Ok(None) };
                match key {
                    Property::Pack | Property::Size => Value::Int32(
                        t.layout[if key == Property::Pack { 2 } else { 3 }]
                            .parse()
                            .unwrap(),
                    ),
                    _ => string(t.layout[usize::from(key == Property::CharSet)]),
                }
            }
            Property::InterfaceMethods | Property::TargetMethods
                if m.type_name.ends_with(".InterfaceMapping") =>
            {
                let interface = m.name.as_deref().unwrap_or("");
                let family = interface.split_once('[').map_or(interface, |(f, _)| f);
                let Some(i) = catalog::lookup(interface).or_else(|| catalog::lookup(family)) else {
                    return Ok(None);
                };
                let Some(t) = t else { return Ok(None) };
                let Some(map) = t.mapping(interface) else {
                    return Ok(None);
                };
                let target = key == Property::TargetMethods;
                let mapped = |name: &str, method: &catalog::Member, is_target: bool| {
                    let Some(sig) = &m.closed_owner else {
                        return member_value(name, method);
                    };
                    let value = Value::TypeSignature(sig.clone());
                    let actual = if is_target {
                        value
                    } else {
                        generics::inherited_type(&value, name)
                    };
                    let Value::TypeSignature(closed) = actual else {
                        return member_value(name, method);
                    };
                    bound_member_value(closed.definition().unwrap_or(name), Some(&closed), method)
                };
                let methods = map[usize::from(target)]
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(|token| {
                        let token = token.parse().unwrap();
                        if target && let Some(method) = t.member(token) {
                            return mapped(owner, method, true);
                        }
                        i.member(token)
                            .map_or(Value::Null, |m| mapped(interface, m, false))
                    })
                    .collect();
                array(frame, "Reflection.MethodInfo", methods, span)?
            }
            _ => return Ok(None),
        }));
    }
    if let Value::TypeSignature(signature) = receiver
        && let Some(flag) = modifier_flag(signature.modifiers().last(), key)
    {
        return Ok(Some(Value::Boolean(flag)));
    }
    let name = match receiver {
        Value::Type(name) => encode(name),
        Value::TypeSignature(signature) if let Some(def) = signature.definition() => {
            let suffix = signature.suffix();
            let constructed = signature.modifiers().is_empty();
            let answer = match key {
                Property::FullName | Property::AssemblyQualifiedName if signature.open() => {
                    Some(Value::Null)
                }
                Property::FullName | Property::AssemblyQualifiedName => {
                    let qualified = key == Property::AssemblyQualifiedName;
                    let extra = if qualified {
                        signature.assembly().name().len() + 2
                    } else {
                        0
                    };
                    crate::limits::materialized_string(
                        frame,
                        signature.full_name_units().saturating_add(extra),
                        span,
                    )?;
                    let mut text = signature.full_name();
                    if qualified {
                        text.push_str(", ");
                        text.push_str(signature.assembly().name());
                    }
                    Some(string(text))
                }
                Property::GenericTypeArguments if constructed => {
                    crate::limits::typed_array(
                        frame,
                        "Type",
                        1,
                        signature.parameters().len(),
                        span,
                    )?;
                    Some(array(
                        frame,
                        "Type",
                        signature.parameters().cloned().map(Value::from).collect(),
                        span,
                    )?)
                }
                Property::GenericTypeParameters => Some(array(frame, "Type", Vec::new(), span)?),
                Property::ContainsGenericParameters => Some(Value::Boolean(signature.open())),
                Property::IsConstructedGenericType | Property::IsGenericType => {
                    Some(Value::Boolean(constructed))
                }
                Property::IsTypeDefinition | Property::IsGenericTypeDefinition => {
                    Some(Value::Boolean(false))
                }
                _ => None,
            };
            if answer.is_some() {
                return Ok(answer);
            }
            Cow::Owned(format!("{def}{suffix}"))
        }
        Value::TypeSignature(pointer) => {
            let suffix = pointer.suffix();
            let flag = match key {
                Property::Name => return Ok(Some(string(suffix))),
                Property::FullName | Property::AssemblyQualifiedName | Property::Namespace => {
                    return Ok(Some(Value::Null));
                }
                Property::ContainsGenericParameters => Some(pointer.open()),
                // PowerShell suppresses the failed interface enumeration on
                // property access. Calling the getter explicitly still throws.
                Property::ImplementedInterfaces
                    if pointer.modifiers().as_slice() == [TypeModifier::Vector] =>
                {
                    return Ok(Some(Value::Null));
                }
                Property::IsFunctionPointer => Some(pointer.modifiers().is_empty()),
                Property::IsUnmanagedFunctionPointer => {
                    Some(pointer.modifiers().is_empty() && pointer.unmanaged())
                }
                Property::IsTypeDefinition => Some(false),
                _ => None,
            };
            if let Some(flag) = flag {
                return Ok(Some(Value::Boolean(flag)));
            }
            Cow::Borrowed(suffix)
        }
        _ => return Ok(None),
    };
    let name = name.as_ref();
    let t = catalog::lookup(name);
    if let Some(flag) = const_flag(name, key) {
        return Ok(Some(Value::Boolean(flag)));
    }
    if let Some(p) = method_parameter(name) {
        let value = match key {
            Property::Name => Some(string(p.parameter.name)),
            Property::GenericParameterAttributes => Some(Value::from(p.parameter.flags)),
            Property::BaseType => Some(ty(p
                .parameter
                .constraints
                .iter()
                .rev()
                .filter_map(|name| pwsh_runtime::TypeId::lookup(name))
                .find(|ty| !ty.is_interface())
                .map_or("System.Object", pwsh_runtime::TypeId::name))),
            Property::FullName | Property::AssemblyQualifiedName => Some(Value::Null),
            Property::GenericParameterPosition => Some(Value::Int32(p.index as i32)),
            Property::DeclaringType | Property::ReflectedType => Some(ty(p.member.declaring)),
            Property::DeclaringMethod => Some(member_value(p.member.declaring, p.member)),
            Property::Namespace => Some(
                generic(p.member.declaring)
                    .rsplit_once('.')
                    .map_or(Value::Null, |(ns, _)| string(ns)),
            ),
            _ => None,
        };
        if value.is_some() {
            return Ok(value);
        }
    }
    if let Some(p) = parameter(name) {
        let result =
            match key {
                Property::Name => Some(string(p.parameter.name)),
                Property::FullName
                | Property::AssemblyQualifiedName
                | Property::DeclaringMethod => Some(Value::Null),
                Property::MetadataToken => Some(Value::Int32(p.parameter.token)),
                Property::GenericParameterPosition => Some(Value::Int32(p.index as i32)),
                Property::GenericParameterAttributes => Some(Value::from(p.parameter.flags)),
                Property::DeclaringType | Property::ReflectedType => Some(ty(p.owner.name)),
                Property::BaseType => Some(ty(
                    if !p.parameter.flags.contains(
                        pwsh_runtime::enums::GenericParameterAttributes::NON_NULLABLE_VALUE,
                    ) {
                        "System.Object"
                    } else {
                        "System.ValueType"
                    },
                )),
                _ => None,
            };
        if result.is_some() {
            return Ok(result);
        }
    }
    let function = name.ends_with(')');
    let compound = element(name).is_some() || function;
    let assembly = || owner_assembly(closed_owner(receiver), name).ok_or(Error::Unsupported(span));
    Ok(Some(match key {
        Property::Name if function => string(""),
        Property::Name => string(simple_name(name)),
        Property::FullName | Property::AssemblyQualifiedName | Property::Namespace if function => {
            Value::Null
        }
        Property::FullName | Property::AssemblyQualifiedName
            if contains_parameters(name)
                && !catalog::lookup(root(name)).is_some_and(|d| d.definition == d.name) =>
        {
            Value::Null
        }
        Property::FullName => string(expand_type(name)),
        Property::Namespace => generic(name)
            .rsplit_once('.')
            .map_or(Value::Null, |(ns, _)| string(ns)),
        Property::AssemblyQualifiedName => {
            string(format!("{}, {}", expand_type(name), assembly()?.name()))
        }
        Property::Assembly => metadata(
            "System.Reflection.RuntimeAssembly",
            assembly()?.name(),
            None,
            None,
            0,
        ),
        Property::Module => {
            let module = assembly()?.module();
            metadata(
                "System.Reflection.RuntimeModule",
                module,
                Some(module),
                None,
                0,
            )
        }
        Property::BaseType => ty(base(name)),
        Property::DeclaringType | Property::ReflectedType => ty(t.map_or("", |t| t.declaring)),
        Property::UnderlyingSystemType => receiver.clone(),
        Property::MetadataToken => Value::Int32(t.map_or(0x02000000, |t| t.token)),
        Property::Guid => metadata(
            "System.Guid",
            t.map_or("00000000-0000-0000-0000-000000000000", |t| t.guid),
            None,
            None,
            0,
        ),
        Property::TypeHandle => Value::Metadata(Rc::new(Metadata {
            type_name: "System.RuntimeTypeHandle".into(),
            text: "System.RuntimeTypeHandle".into(),
            owner: Some(name.into()),
            closed_owner: closed_owner(receiver).cloned(),
            name: None,
            token: 0,
        })),
        Property::MemberType => Value::from(if t.is_some_and(|t| !t.declaring.is_empty()) {
            MemberTypes::NESTED_TYPE
        } else {
            MemberTypes::TYPE_INFO
        }),
        Property::Attributes => {
            use pwsh_runtime::enums::TypeAttributes;
            Value::from(t.map_or_else(
                || {
                    if rank(name).is_some() {
                        TypeAttributes::PUBLIC
                            | TypeAttributes::SEALED
                            | TypeAttributes::SERIALIZABLE
                    } else {
                        TypeAttributes::PUBLIC
                    }
                },
                |t| t.attributes,
            ))
        }
        Property::StructLayoutAttribute if compound || t.is_none_or(|t| t.layout[0].is_empty()) => {
            Value::Null
        }
        Property::StructLayoutAttribute => metadata(
            "System.Runtime.InteropServices.StructLayoutAttribute",
            "System.Runtime.InteropServices.StructLayoutAttribute",
            None,
            Some(name),
            0,
        ),
        Property::TypeInitializer => t
            .and_then(|t| t.members().find(|m| m.name == ".cctor"))
            .map_or(Value::Null, |m| {
                bound_member_value(name, closed_owner(receiver), m)
            }),
        Property::ImplementedInterfaces => super::interface_array(frame, receiver, name, span)?,
        Property::GenericTypeArguments | Property::GenericTypeParameters => {
            let definition = t.is_some_and(|t| t.name == t.definition);
            let args = if (key == Property::GenericTypeParameters) == definition {
                generic_arguments(name)
            } else {
                Vec::new()
            };
            array(frame, "Type", args, span)?
        }
        Property::CustomAttributes => attribute_values(frame, name, None, false, true, span)?,
        Property::DeclaredConstructors
        | Property::DeclaredEvents
        | Property::DeclaredFields
        | Property::DeclaredMembers
        | Property::DeclaredMethods
        | Property::DeclaredNestedTypes
        | Property::DeclaredProperties => {
            return search::declared(frame, name, key, span, closed_owner(receiver)).map(Some);
        }
        _ => return Ok(None),
    }))
}
