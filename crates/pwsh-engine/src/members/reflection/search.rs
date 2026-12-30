//! Member selection follows the adapter's selected overload and CLR
//! BindingFlags. A null result is distinct from an ambiguous lookup.
use super::*;
use crate::members::catalog::Operation as Op;

use pwsh_runtime::TypeRef;
use pwsh_runtime::enums::BindingFlags as Binding;
use pwsh_runtime::enums::CallingConventions;
use pwsh_runtime::enums::MemberTypes as MemberMask;
use pwsh_runtime::enums::NativeEnum;
pub(super) const DEFAULT: Binding = Binding::INSTANCE
    .union(Binding::STATIC)
    .union(Binding::PUBLIC);
const ALL_DECLARED: Binding = DEFAULT
    .union(Binding::NON_PUBLIC)
    .union(Binding::DECLARED_ONLY);

#[derive(Clone, Copy)]
enum Category {
    Constructor,
    Event,
    Field,
    Method,
    Property,
    NestedType,
    Member,
}
impl Category {
    fn metadata(self) -> (MemberMask, &'static str) {
        match self {
            Self::Constructor => (MemberMask::CONSTRUCTOR, "Reflection.ConstructorInfo"),
            Self::Event => (MemberMask::EVENT, "Reflection.EventInfo"),
            Self::Field => (MemberMask::FIELD, "Reflection.FieldInfo"),
            Self::Method => (MemberMask::METHOD, "Reflection.MethodInfo"),
            Self::Property => (MemberMask::PROPERTY, "Reflection.PropertyInfo"),
            Self::NestedType => (MemberMask::NESTED_TYPE, "Type"),
            Self::Member => (MemberMask::ALL, "Reflection.MemberInfo"),
        }
    }
}

// The CLR synthesizes accessors and constructors per array shape. These
// members share a nil MethodDef token and are absent from System.Array.
pub(super) const ARRAY_TOKEN: i32 = 0x06000000;
struct Query<'a> {
    kinds: MemberMask,
    flags: Binding,
    name: Option<&'a str>,
    types: Option<&'a [TypeRef]>,
    generic: Option<i32>,
    wildcard: bool,
}
impl Query<'_> {
    fn matches(&self, name: &str) -> bool {
        let Some(request) = self.name else {
            return true;
        };
        let prefix = self.wildcard && request.ends_with('*');
        let request = if prefix {
            &request[..request.len() - 1]
        } else {
            request
        };
        let actual = if prefix {
            name.get(..request.len()).unwrap_or(name)
        } else {
            name
        };
        if self.flags.contains(Binding::IGNORE_CASE) {
            actual.eq_ignore_ascii_case(request)
        } else {
            actual == request
        }
    }
    fn synthesized(
        &self,
        owner: &str,
        closed: Option<&TypeSignature>,
        filter_attr: Option<i32>,
    ) -> Vec<Value> {
        let mut out = Vec::new();
        let Some(rank) = rank(owner) else { return out };
        if !self.flags.contains(Binding::PUBLIC | Binding::INSTANCE)
            || self.generic.is_some_and(|n| n != 0)
        {
            return out;
        }
        let inner = element(owner).unwrap();
        let display = if closed.is_some() {
            "{element}"
        } else if const_flag(inner, Property::IsPrimitive) == Some(true) {
            simple(inner)
        } else {
            inner
        };
        let mut add = |name: &str, result: &str, count: usize| {
            let ctor = name == ".ctor";
            let kind = if ctor { 1 } else { 8 };
            // CLR array accessors are public instance methods. The
            // constructors also carry MethodAttributes.RTSpecialName.
            let attributes = if ctor { 0x1006 } else { 6 };
            if self.kinds.bits() & kind == 0
                || !self.matches(name)
                || filter_attr.is_some_and(|bits| !attributes_match(kind, attributes, bits))
            {
                return;
            }
            let set = name == "Set";
            if let Some(types) = self.types {
                if types.len() != count + usize::from(set)
                    || types[..count]
                        .iter()
                        .any(|t| !matches!(t, TypeRef::Named(n) if n.as_ref() == "System.Int32"))
                {
                    return;
                }
                if set {
                    let expected = match closed {
                        Some(sig) => {
                            element(sig.suffix()).map(|s| TypeRef::Signature(sig.with_suffix(s)))
                        }
                        None => type_ref(inner),
                    };
                    if types.get(count) != expected.as_ref() {
                        return;
                    }
                }
            }
            let mut params = vec!["Int32"; count];
            if set {
                params.push(display)
            }
            let signature = format!("{result} {name}({})", params.join(", "));
            let class = if ctor {
                "System.Reflection.RuntimeConstructorInfo"
            } else {
                "System.Reflection.RuntimeMethodInfo"
            };
            out.push(Value::Metadata(Rc::new(Metadata {
                type_name: class.into(),
                text: signature.into(),
                name: Some(name.into()),
                owner: Some(owner.into()),
                closed_owner: closed.cloned(),
                token: ARRAY_TOKEN,
            })));
        };
        add("Get", display, rank);
        add("Set", "Void", rank);
        add("Address", &format!("{display}&"), rank);
        add(".ctor", "Void", rank);
        if owner.ends_with("[]") {
            let mut nested = inner;
            let mut count = 1;
            while let Some(next) = nested.strip_suffix("[]") {
                count += 1;
                add(".ctor", "Void", count);
                nested = next;
            }
        } else {
            add(".ctor", "Void", rank * 2)
        }
        out
    }
}

pub(super) fn array_member(
    owner: &str,
    closed: Option<&TypeSignature>,
    name: &str,
) -> Option<Value> {
    Query {
        kinds: MemberMask::CONSTRUCTOR | MemberMask::METHOD,
        flags: ALL_DECLARED,
        name: Some(name),
        types: None,
        generic: None,
        wildcard: false,
    }
    .synthesized(owner, closed, None)
    .into_iter()
    .next()
}

pub(super) fn declared(
    frame: &mut Frame<'_>,
    name: &str,
    plural: Property,
    span: Span,
    closed: Option<&TypeSignature>,
) -> Result<Value, Error> {
    let (kind, element) = match plural {
        Property::DeclaredConstructors => Category::Constructor,
        Property::DeclaredEvents => Category::Event,
        Property::DeclaredFields => Category::Field,
        Property::DeclaredMethods => Category::Method,
        Property::DeclaredProperties => Category::Property,
        Property::DeclaredNestedTypes => Category::NestedType,
        Property::DeclaredMembers => Category::Member,
        _ => return Err(Error::Unsupported(span)),
    }
    .metadata();
    let mut entries = Query {
        kinds: kind,
        flags: ALL_DECLARED,
        name: None,
        types: None,
        generic: None,
        wildcard: false,
    }
    .synthesized(name, closed, None);
    entries.extend(
        member_table(name)
            .into_iter()
            .flat_map(Type::members)
            .filter(|m| m.kind & kind.bits() != 0 && declared_on(m, name))
            .map(|m| bound_member_value(name, closed, m)),
    );
    if kind == MemberMask::NESTED_TYPE {
        sequence(frame, MetadataSequence::DeclaredNestedTypes, entries, span)
    } else {
        array(frame, element, entries, span)
    }
}

pub(super) fn check_modifiers(
    frame: &Frame<'_>,
    call: &Call<'_>,
    value: &Value,
) -> Result<(), Error> {
    match value {
        Value::Null => Ok(()),
        Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::Array(a)) if a.is_empty()) => {
            Ok(())
        }
        Value::Int32(n) if *n > 0 => Ok(()),
        Value::String(_) => Err(call.missing()),
        _ => Err(call.conversion(
            frame,
            value,
            "modifiers",
            "System.Reflection.ParameterModifier[]",
        )),
    }
}

pub(super) fn flags<T: NativeEnum>(value: &Value) -> Option<T> {
    if let Value::String(s) = value
        && let Some(n) = T::KIND.parse(s)
    {
        return T::try_from(n.bits()).ok();
    }
    T::try_from(number(value)?).ok()
}

// MemberFilter.FilterAttribute checks access flags as an exact access
// mode and the remaining supported method/field flags as a subset.
fn attributes_match(kind: i32, attributes: i32, requested: i32) -> bool {
    let supported = match kind {
        1 | 8 => 0x10 | 0x20 | 0x40 | 0x400 | 0x800,
        4 => 0x10 | 0x20 | 0x40 | 0x80 | 0x2000,
        _ => return false,
    };
    let access = requested & 7;
    (access == 0 || access == attributes & 7)
        && attributes & requested & supported == requested & supported
}

pub(super) fn visible(m: &catalog::Member, name: &str, flags: Binding) -> bool {
    if flags.bits() & m.mask & (Binding::PUBLIC | Binding::NON_PUBLIC).bits() == 0 {
        return false;
    }
    if m.kind == 128 {
        return declared_on(m, name);
    }
    if flags.bits() & m.mask & (Binding::STATIC | Binding::INSTANCE).bits() == 0 {
        return false;
    }
    if !declared_on(m, name)
        && (flags.contains(Binding::DECLARED_ONLY)
            || m.mask & 128 != 0
            || m.mask & Binding::STATIC.bits() != 0 && !flags.contains(Binding::FLATTEN_HIERARCHY))
    {
        return false;
    }
    true
}

pub(super) fn find(
    frame: &mut Frame<'_>,
    call: &Call<'_>,
    params: &[Param],
    closed: Option<&TypeSignature>,
) -> Result<Value, Error> {
    let name = call.name;
    let method = call.method;
    let (category, plural, declared) = match method {
        Op::GetConstructor => (Category::Constructor, false, false),
        Op::GetConstructors => (Category::Constructor, true, false),
        Op::GetDeclaredEvent => (Category::Event, false, true),
        Op::GetDeclaredField => (Category::Field, false, true),
        Op::GetDeclaredMethod => (Category::Method, false, true),
        Op::GetDeclaredMethods => (Category::Method, true, true),
        Op::GetDeclaredNestedType => (Category::NestedType, false, true),
        Op::GetDeclaredProperty => (Category::Property, false, true),
        Op::GetEvent => (Category::Event, false, false),
        Op::GetEvents => (Category::Event, true, false),
        Op::GetField => (Category::Field, false, false),
        Op::GetFields => (Category::Field, true, false),
        Op::GetMember | Op::GetMembers | Op::FindMembers | Op::GetDefaultMembers => {
            (Category::Member, true, false)
        }
        Op::GetMethod => (Category::Method, false, false),
        Op::GetMethods => (Category::Method, true, false),
        Op::GetNestedType => (Category::NestedType, false, false),
        Op::GetNestedTypes => (Category::NestedType, true, false),
        Op::GetProperties => (Category::Property, true, false),
        Op::GetProperty => (Category::Property, false, false),
        _ => return Err(call.missing()),
    };
    let mut flags_mask = if declared { ALL_DECLARED } else { DEFAULT };
    let (mut kinds, element) = category.metadata();
    let mut requested = None;
    let mut filter_attr = None;
    let mut filter_name = None;
    let mut expected = None;
    let mut generic = None;
    let mut types = None;
    for (param, v) in params.iter().zip(call.args) {
        match param {
            Param::BindingFlags => {
                flags_mask = flags::<Binding>(v).ok_or_else(|| {
                    call.conversion(frame, v, "bindingAttr", "System.Reflection.BindingFlags")
                })?
            }
            Param::MemberTypes => {
                kinds = flags::<MemberMask>(v).ok_or_else(|| {
                    call.conversion(frame, v, "type", "System.Reflection.MemberTypes")
                })?
            }
            Param::String => {
                let name = data::scalar_string(v).ok_or_else(|| call.null("name"))?;
                crate::limits::text(frame, &name, call.span)?;
                requested = Some(name);
            }
            Param::TypeArray => {
                types = Some(type_operands(frame, v, call.span).ok_or_else(|| {
                    if arguments(frame, v).contains(&Value::Null) || *v == Value::Null {
                        call.null("types")
                    } else {
                        call.conversion(frame, v, "types", "System.Type[]")
                    }
                })?)
            }
            Param::Type if *v != Value::Null => {
                expected = Some(
                    type_operand(v, call.span)
                        .ok_or_else(|| call.conversion(frame, v, "returnType", "System.Type"))?,
                )
            }
            Param::Int => {
                let n = number(v).ok_or_else(|| call.missing())?;
                if n < 0 {
                    return Err(call.error("ArgumentOutOfRangeException",format!("genericParameterCount ('{n}') must be a non-negative value. (Parameter 'genericParameterCount')\nActual value was {n}.")));
                }
                generic = Some(n)
            }
            Param::CallingConventions => {
                flags::<CallingConventions>(v).ok_or_else(|| {
                    call.conversion(
                        frame,
                        v,
                        "callConvention",
                        "System.Reflection.CallingConventions",
                    )
                })?;
            }
            Param::ParameterModifierArray => check_modifiers(frame, call, v)?,
            Param::Binder if *v != Value::Null => {
                return Err(call.conversion(frame, v, "binder", "System.Reflection.Binder"));
            }
            Param::MemberFilter if *v != Value::Null => {
                let invalid =
                    || call.conversion(frame, v, "filter", "System.Reflection.MemberFilter");
                let Value::Metadata(m) = v else {
                    return Err(invalid());
                };
                let criteria = call.args.last().unwrap();
                match m.name.as_deref() {
                    Some("FilterName" | "FilterNameIgnoreCase") => {
                        let Value::String(s) = criteria else {
                            return Err(call.error(
                                "InvalidFilterCriteriaException",
                                "A String must be provided for the filter criteria.",
                            ));
                        };
                        filter_name = Some(m.name.as_deref() == Some("FilterNameIgnoreCase"));
                        requested = Some(s.trim().to_owned());
                    }
                    Some("FilterAttribute") => {
                        let Value::Int32(n) = criteria else {
                            return Err(call.error(
                                "InvalidFilterCriteriaException",
                                "An Int32 must be provided for the filter criteria.",
                            ));
                        };
                        filter_attr = Some(*n);
                    }
                    _ => return Err(invalid()),
                }
            }
            _ => {}
        }
    }
    let query = Query {
        kinds,
        flags: match filter_name {
            Some(true) => flags_mask | Binding::IGNORE_CASE,
            Some(false) => flags_mask.without(Binding::IGNORE_CASE),
            None => flags_mask,
        },
        name: requested.as_deref(),
        types: types.as_deref(),
        generic,
        wildcard: method == Op::GetMember || filter_name.is_some(),
    };
    let mut generated = if method == Op::GetDefaultMembers {
        Vec::new()
    } else {
        query.synthesized(name, closed, filter_attr)
    };
    let mut best = usize::MAX;
    let mut found = Vec::new();
    let t = member_table(name);
    let substitution = Substitution::new(name);
    let exact = query
        .name
        .filter(|key| !query.wildcard || !key.ends_with('*'));
    for m in t.into_iter().flat_map(|t| t.candidates(exact)) {
        if m.kind & kinds.bits() == 0
            || filter_attr.is_some_and(|bits| !attributes_match(m.kind, m.attributes, bits))
            || !visible(m, name, flags_mask)
            || method == Op::GetDefaultMembers && m.mask & 64 == 0
            || generic.is_some_and(|n| m.generic != n)
            || expected
                .as_ref()
                .is_some_and(|n| substitution.result_type(m, closed).as_ref() != Some(n))
        {
            continue;
        }
        if !query.matches(m.name) {
            continue;
        }
        if let Some(types) = &types {
            if parts(m.parameters).count() != types.len() {
                continue;
            }
            let mut score = 0;
            let good = types.iter().zip(parts(m.parameters)).all(|(input, name)| {
                // Compare the shared argument directly. Its expanded name can
                // be exponentially larger than the catalogue parameter.
                let Some(target) = substitution.member_type(name, m, closed) else {
                    return false;
                };
                if *input == target {
                    return true;
                }
                if flags_mask.contains(Binding::EXACT_BINDING) {
                    return false;
                }
                if let (TypeRef::Named(input), TypeRef::Named(expected)) = (input, &target)
                    && can_widen(input, expected)
                {
                    score += 1;
                    true
                } else {
                    let object =
                        matches!(&target, TypeRef::Named(n) if n.as_ref() == "System.Object");
                    if !generics::type_assignable(input.clone(), target) {
                        return false;
                    }
                    score += if object { 3 } else { 2 };
                    true
                }
            });
            if !good || score > best {
                continue;
            }
            if score < best {
                found.clear();
                best = score
            }
        }
        found.push(m);
    }
    if plural {
        // MemberInfo[] groups methods before constructors.
        let mut constructors = generated.split_off(generated.partition_point(
            |v| matches!(v,Value::Metadata(m) if m.name.as_deref()!=Some(".ctor")),
        ));
        let methods = found.partition_point(|m| m.kind == 8);
        generated.extend(
            found[..methods]
                .iter()
                .map(|m| bound_member_value(name, closed, m)),
        );
        generated.append(&mut constructors);
        generated.extend(
            found[methods..]
                .iter()
                .map(|m| bound_member_value(name, closed, m)),
        );
        if method == Op::GetDeclaredMethods {
            return sequence(
                frame,
                MetadataSequence::DeclaredMethods,
                generated,
                call.span,
            );
        }
        return array(frame, element, generated, call.span);
    }
    if generated.len() > 1 {
        return Err(call.error(
            "AmbiguousMatchException",
            format!("Ambiguous match found for '{name}'."),
        ));
    }
    if let Some(value) = generated.pop() {
        return Ok(value);
    }
    match found.as_slice() {
        [] => Ok(Value::Null),
        [m] => Ok(bound_member_value(name, closed, m)),
        [first, ..] => {
            let owner = if !declared_on(first, name) {
                first.declaring.to_owned()
            } else if let Some(sig) = closed {
                crate::limits::materialized_string(frame, sig.units(), call.span)?;
                sig.to_string()
            } else {
                display_type(&expand_type(name))
            };
            let signature = match bound_member_value(name, closed, first) {
                Value::Metadata(m) => metadata_text(frame, &m, call.span)?,
                _ => substitution.signature(first).into_owned(),
            };
            Err(call.error(
                "AmbiguousMatchException",
                format!("Ambiguous match found for '{owner} {signature}'."),
            ))
        }
    }
}
