//! Type and reflected-member property access, shared with explicit getters.
use super::*;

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
    key: &str,
    span: Span,
) -> Result<Option<Value>, Error> {
    if let Value::Metadata(m) = receiver {
        let owner = m.owner.as_deref().unwrap_or("");
        let t = catalog::lookup(owner);
        let member = t
            .or_else(|| catalog::lookup(base(owner)))
            .and_then(|t| t.member(m.token));
        if m.token == search::ARRAY_TOKEN
            && let Some(inner) = element(owner)
        {
            let constructor = m.name.as_deref() == Some(".ctor");
            let value = match key {
                "DECLARINGTYPE" => Some(ty(owner)),
                "RETURNTYPE" => Some(match m.name.as_deref() {
                    Some("Get") => ty(inner),
                    Some("Set") => ty("System.Void"),
                    Some("Address") => ty(&format!("{inner}&")),
                    _ => Value::Null,
                }),
                "ISCONSTRUCTOR" => Some(Value::Boolean(constructor)),
                "ISPUBLIC" => Some(Value::Boolean(true)),
                "MEMBERTYPE" => Some(enum_variant(
                    "System.Reflection.MemberTypes",
                    if constructor { 1 } else { 8 },
                )),
                _ => None,
            };
            if value.is_some() {
                return Ok(value);
            }
        }
        return Ok(Some(match key {
            "NAME" => m.name.clone().map_or(Value::Null, string),
            "FULLNAME" => string(m.text.clone()),
            "METADATATOKEN" | "VALUE__" => Value::Int32(m.token),
            "ATTRIBUTETYPE" | "REFLECTEDTYPE" | "TARGETTYPE" => ty(owner),
            "INTERFACETYPE" => ty(m.name.as_deref().unwrap_or("")),
            "DECLARINGTYPE" => ty(member.map_or("", |m| m.declaring)),
            "FIELDTYPE" | "PROPERTYTYPE" | "RETURNTYPE" | "EVENTHANDLERTYPE" => {
                ty(member.map_or("", |m| m.result))
            }
            "MEMBERTYPE" => enum_variant(
                "System.Reflection.MemberTypes",
                member.map_or(0, |m| m.kind),
            ),
            "ISSTATIC" => Value::Boolean(member.is_some_and(|m| m.mask & 8 != 0)),
            "ISPUBLIC" => Value::Boolean(member.is_some_and(|m| m.mask & 16 != 0)),
            "ISGENERICMETHOD" | "ISGENERICMETHODDEFINITION" => {
                Value::Boolean(member.is_some_and(|m| m.generic > 0))
            }
            "ISCONSTRUCTOR" => Value::Boolean(member.is_some_and(|m| m.kind == 1)),
            "PACK" | "SIZE" | "CHARSET" | "VALUE"
                if m.type_name.ends_with(".StructLayoutAttribute") =>
            {
                let Some(t) = t else { return Ok(None) };
                match key {
                    "PACK" | "SIZE" => {
                        Value::Int32(t.layout[if key == "PACK" { 2 } else { 3 }].parse().unwrap())
                    }
                    _ => string(t.layout[usize::from(key == "CHARSET")]),
                }
            }
            "INTERFACEMETHODS" | "TARGETMETHODS" if m.type_name.ends_with(".InterfaceMapping") => {
                let interface = m.name.as_deref().unwrap_or("");
                let Some(i) = catalog::lookup(interface) else {
                    return Ok(None);
                };
                let Some(t) = t else { return Ok(None) };
                let Some(map) = t.mappings.get(interface) else {
                    return Ok(None);
                };
                let target = key == "TARGETMETHODS";
                let methods = map[usize::from(target)]
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(|token| {
                        let token = token.parse().unwrap();
                        if target && let Some(method) = t.member(token) {
                            return member_value(owner, method);
                        }
                        i.member(token)
                            .map_or(Value::Null, |m| member_value(interface, m))
                    })
                    .collect();
                array(frame, "Reflection.MethodInfo", methods, span)?
            }
            _ => return Ok(None),
        }));
    }
    let Value::Type(name) = receiver else {
        return Ok(None);
    };
    let name = encode(name);
    let name = name.as_ref();
    let t = catalog::lookup(name);
    if let Some(flag) = const_flag(name, key) {
        return Ok(Some(Value::Boolean(flag)));
    }
    if let Some(p) = parameter(name) {
        let result = match key {
            "NAME" => Some(string(p.parameter.name)),
            "FULLNAME" | "ASSEMBLYQUALIFIEDNAME" | "DECLARINGMETHOD" => Some(Value::Null),
            "METADATATOKEN" => Some(Value::Int32(p.parameter.token)),
            "GENERICPARAMETERPOSITION" => Some(Value::Int32(p.index as i32)),
            "GENERICPARAMETERATTRIBUTES" => Some(metadata(
                "System.Reflection.GenericParameterAttributes",
                p.parameter.text,
                None,
                None,
                p.parameter.flags,
            )),
            "DECLARINGTYPE" | "REFLECTEDTYPE" => Some(ty(p.owner.name)),
            "BASETYPE" => Some(ty(if p.parameter.flags & 8 == 0 {
                "System.Object"
            } else {
                "System.ValueType"
            })),
            _ => None,
        };
        if result.is_some() {
            return Ok(result);
        }
    }
    let function = name.ends_with(')');
    let compound = element(name).is_some() || function;
    let assembly = assembly(name);
    Ok(Some(match key {
        "NAME" => string(if function { "" } else { simple(name) }),
        "FULLNAME" | "ASSEMBLYQUALIFIEDNAME" | "NAMESPACE" if function => Value::Null,
        "FULLNAME" => string(expand_type(name)),
        "NAMESPACE" => generic(name)
            .rsplit_once('.')
            .map_or(Value::Null, |(ns, _)| string(ns)),
        "ASSEMBLYQUALIFIEDNAME" => string(format!("{}, {assembly}", expand_type(name))),
        "ASSEMBLY" => metadata("System.Reflection.RuntimeAssembly", assembly, None, None, 0),
        "MODULE" => {
            let module = t.map_or("System.Private.CoreLib.dll", |t| t.module);
            metadata(
                "System.Reflection.RuntimeModule",
                module,
                Some(module),
                None,
                0,
            )
        }
        "BASETYPE" => ty(base(name)),
        "DECLARINGTYPE" | "REFLECTEDTYPE" => ty(t.map_or("", |t| t.declaring)),
        "UNDERLYINGSYSTEMTYPE" => receiver.clone(),
        "METADATATOKEN" => Value::Int32(t.map_or(0x02000000, |t| t.token)),
        "GUID" => metadata(
            "System.Guid",
            t.map_or("00000000-0000-0000-0000-000000000000", |t| t.guid),
            None,
            None,
            0,
        ),
        "TYPEHANDLE" => metadata(
            "System.RuntimeTypeHandle",
            "System.RuntimeTypeHandle",
            None,
            Some(name),
            0,
        ),
        "MEMBERTYPE" => enum_variant(
            "System.Reflection.MemberTypes",
            if t.is_some_and(|t| !t.declaring.is_empty()) {
                128
            } else {
                32
            },
        ),
        "ATTRIBUTES" => {
            let (n, text) = t.map_or_else(
                || {
                    if rank(name).is_some() {
                        (8449, "Public, Sealed, Serializable")
                    } else {
                        (1, "Public")
                    }
                },
                |t| (t.attributes, t.attr_text),
            );
            metadata("System.Reflection.TypeAttributes", text, None, None, n)
        }
        "STRUCTLAYOUTATTRIBUTE" if compound || t.is_none_or(|t| t.layout[0].is_empty()) => {
            Value::Null
        }
        "STRUCTLAYOUTATTRIBUTE" => metadata(
            "System.Runtime.InteropServices.StructLayoutAttribute",
            "System.Runtime.InteropServices.StructLayoutAttribute",
            None,
            Some(name),
            0,
        ),
        "TYPEINITIALIZER" => t
            .and_then(|t| t.members().find(|m| m.name == ".cctor"))
            .map_or(Value::Null, |m| member_value(name, m)),
        "IMPLEMENTEDINTERFACES" => types_array(frame, &interfaces(name), span)?,
        "GENERICTYPEARGUMENTS" | "GENERICTYPEPARAMETERS" => {
            let definition = t.is_some_and(|t| t.name == t.definition);
            let args = if (key == "GENERICTYPEPARAMETERS") == definition {
                generic_arguments(name)
            } else {
                Vec::new()
            };
            array(frame, "Type", args, span)?
        }
        "CUSTOMATTRIBUTES" => attribute_values(frame, name, None, false, true, span)?,
        _ if key.starts_with("DECLARED") => {
            return search::declared(frame, name, &key[8..], span).map(Some);
        }
        _ => return Ok(None),
    }))
}
